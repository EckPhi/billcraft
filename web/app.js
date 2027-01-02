"use strict";
// BillCraft web interface: a small single-page app on top of the JSON API.
// Layout: sidebar (organization, integrations) | invoice list | preview,
// a separate settings area, and an organization overview.

// ---------- helpers ----------
function h(tag, attrs, ...kids) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (v === null || v === undefined || v === false) continue;
    if (k.startsWith("on")) el.addEventListener(k.slice(2), v);
    else if (k === "class") el.className = v;
    else if (k === "style") el.setAttribute("style", v);
    else if (k === "value") el.value = v;
    else if (k === "checked") el.checked = !!v;
    else if (k === "indeterminate") el.indeterminate = !!v;
    else if (k === "html") el.innerHTML = v;
    else el.setAttribute(k, v === true ? "" : (k === "href" || k === "src" ? instancePath(v) : v));
  }
  for (const kid of kids.flat(Infinity)) {
    if (kid === null || kid === undefined || kid === false) continue;
    el.append(kid instanceof Node ? kid : document.createTextNode(String(kid)));
  }
  return el;
}
const $ = (sel, root = document) => root.querySelector(sel);

const ICONS = {
  bank: '<path d="M3 21h18M4 10h16M12 3 3 8v2h18V8zM6 10v8M10 10v8M14 10v8M18 10v8"/>',
  alert: '<path d="M10.3 3.9 1.8 18a2 2 0 0 0 1.7 3h17a2 2 0 0 0 1.7-3L13.7 3.9a2 2 0 0 0-3.4 0z"/><path d="M12 9v4M12 17h.01"/>',
  search: '<circle cx="10.5" cy="10.5" r="6.5"/><path d="m16 16 5 5"/>',
  plus: '<path d="M12 5v14M5 12h14"/>',
  clock: '<circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/>',
  gear: '<circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z"/>',
  updown: '<path d="m7 15 5 5 5-5M7 9l5-5 5 5"/>',
  inbox: '<path d="M22 12h-6l-2 3h-4l-2-3H2"/><path d="M5.5 5h13l3.5 7v6a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2v-6z"/>',
  stack: '<path d="m12 2 10 5-10 5L2 7z"/><path d="m2 17 10 5 10-5M2 12l10 5 10-5"/>',
  radar: '<circle cx="12" cy="12" r="10"/><circle cx="12" cy="12" r="6"/><path d="M12 12 19 5"/>',
  back: '<path d="M9 14 4 9l5-5"/><path d="M4 9h11a5 5 0 0 1 0 10h-1"/>',
  upload: '<path d="M12 15V3M7 8l5-5 5 5"/><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/>',
  sliders: '<path d="M4 21v-7M4 10V3M12 21v-9M12 8V3M20 21v-5M20 12V3M1 14h6M9 8h6M17 16h6"/>',
  box: '<path d="M21 16V8a2 2 0 0 0-1-1.7l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.7l7 4a2 2 0 0 0 2 0l7-4a2 2 0 0 0 1-1.7z"/><path d="M3.3 7 12 12l8.7-5M12 22V12"/>',
  tag: '<path d="M20.6 13.4 13.4 20.6a2 2 0 0 1-2.8 0L3 13V3h10l7.6 7.6a2 2 0 0 1 0 2.8z"/><circle cx="7.5" cy="7.5" r="1.5"/>',
  users: '<path d="M17 21v-2a4 4 0 0 0-4-4H5a4 4 0 0 0-4 4v2"/><circle cx="9" cy="7" r="4"/><path d="M23 21v-2a4 4 0 0 0-3-3.9M16 3.1a4 4 0 0 1 0 7.8"/>',
  server: '<rect x="2" y="3" width="20" height="8" rx="2"/><rect x="2" y="13" width="20" height="8" rx="2"/><path d="M6 7h.01M6 17h.01"/>',
  trash: '<path d="M3 6h18M8 6V4h8v2M19 6l-1 14H6L5 6"/>',
  flask: '<path d="M9 3h6M10 3v6l-5.5 9.5A1.7 1.7 0 0 0 6 21h12a1.7 1.7 0 0 0 1.5-2.5L14 9V3M7.5 15h9"/>',
  mail: '<rect x="2" y="4" width="20" height="16" rx="2"/><path d="m22 6-10 7L2 6"/>',
  doc: '<path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><path d="M14 2v6h6M9 13h6M9 17h4"/>',
  play: '<path d="m6 3 14 9-14 9z"/>',
  grid: '<rect x="3" y="3" width="7" height="7"/><rect x="14" y="3" width="7" height="7"/><rect x="3" y="14" width="7" height="7"/><rect x="14" y="14" width="7" height="7"/>',
  building: '<rect x="4" y="2" width="16" height="20" rx="2"/><path d="M9 22v-4h6v4M8 6h.01M16 6h.01M12 6h.01M12 10h.01M12 14h.01M16 10h.01M16 14h.01M8 10h.01M8 14h.01"/>',
  download: '<path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4M7 10l5 5 5-5M12 15V3"/>',
  folder: '<path d="M22 19a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h5l2 3h9a2 2 0 0 1 2 2z"/>',
  hook: '<path d="M18 16.98h-5.99c-1.1 0-1.95.94-2.48 1.9A4 4 0 0 1 2 17c.01-.7.2-1.4.57-2"/><path d="m6 17 3.13-5.78c.53-.97.1-2.18-.5-3.1a4 4 0 1 1 6.89-4.06"/><path d="m12 6 3.13 5.73C15.66 12.7 16.9 13 18 13a4 4 0 0 1 0 8"/>',
  leaf: '<path d="M11 20A7 7 0 0 1 9.8 6.1C15.5 5 17 4.48 19 2c1 2 2 4.18 2 8 0 5.5-4.78 10-10 10Z"/><path d="M2 21c0-3 1.85-5.36 5.08-6"/>',
  calc: '<rect x="4" y="2" width="16" height="20" rx="2"/><path d="M8 6h8M8 10h.01M12 10h.01M16 10h.01M8 14h.01M12 14h.01M16 14h.01M8 18h.01M12 18h.01M16 18h.01"/>',
  key: '<circle cx="7.5" cy="15.5" r="5.5"/><path d="m21 2-9.6 9.6M15.5 7.5l3 3L22 7l-3-3"/>',
  code: '<path d="m16 18 6-6-6-6M8 6l-6 6 6 6"/>',
  sparkle: '<path d="M12 3v4M12 17v4M3 12h4M17 12h4M5.6 5.6l2.8 2.8M15.6 15.6l2.8 2.8M5.6 18.4l2.8-2.8M15.6 8.4l2.8-2.8"/>',
  pencil: '<path d="M17 3a2.8 2.8 0 1 1 4 4L7.5 20.5 2 22l1.5-5.5z"/>',
  pointer: '<path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><path d="M14 2v6h6"/><path d="m10 12 5 2-2 1-1 2z"/>',
};
function icon(name, cls) { return h("span", { class: cls || "ico", html: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">${ICONS[name] || ""}</svg>` }); }

let currentOrg = localStorage.getItem("billcraft-org") || "";
async function api(method, path, body, org = currentOrg) {
  const opts = { method, headers: { "X-Org": org } };
  if (body instanceof FormData) opts.body = body;
  else if (body !== undefined) { opts.body = JSON.stringify(body); opts.headers["Content-Type"] = "application/json"; }
  const r = await fetch(instancePath(path), opts);
  if (r.status === 401) { if (!loginVisible) askDesktopApp(); showLogin(); refreshLogin(); throw Object.assign(new Error(tr("Please sign in")), { status: 401 }); }
  const text = await r.text();
  let data = null;
  try { data = text ? JSON.parse(text) : null; } catch { data = text; }
  if (r.status === 404 && data && data.error === "Unknown organization" && currentOrg && org === currentOrg) {
    // The selected organization was deleted elsewhere: switch to the default and refresh.
    currentOrg = ""; localStorage.removeItem("billcraft-org");
    reload().then(() => { applyHash(); render(); }).catch(fail);
    throw new Error(tr("This organization no longer exists. Switched to another organization; please try again."));
  }
  // Someone with the server password may only become an administrator, and then sets up a second step.
  if (r.status === 403 && data?.needsAdministrator) showNewAdministrator();
  if (r.status === 403 && data?.needsSecondStep) showSecondStep();
  if (!r.ok) throw Object.assign(new Error((data && serverText(data.error)) || tr`Request failed (${r.status})`), { data, status: r.status });
  return data;
}

function toast(msg, isError) {
  const t = h("div", { class: "toast" + (isError ? " error" : "") }, msg);
  $("#toasts").append(t);
  setTimeout(() => t.remove(), isError ? 7000 : 3500);
}
const uploadSummary = (r) => [
  trn(r.added, "{0} document added", "{0} documents added", r.added) + (r.skipped ? `, ${tr`${r.skipped} skipped`}` : ""),
  ...(r.duplicates || []).slice(0, 3).map((d) => d.deleted ? tr`${d.file} is already saved as ${d.name || d.id}, in the trash` : tr`${d.file} is already saved as ${d.name || d.id}`),
  r.failed?.length ? tr`Could not save ${r.failed.join(", ")}. Upload again.` : "",
  ...(r.unreadable || []).map((f) => tr`Could not read the e-invoice ${f.file}: ${serverText(f.error)}`),
  r.incomplete ? tr("The upload broke off, so check that no file is missing.") : "",
].filter(Boolean).join(". ").replaceAll(".. ", ". ");
const fail = (e) => toast(e.message || String(e), true);

function modal(title, body, actions, wide, dismiss, { nativeDialog = false, returnFocus } = {}) {
  const back = nativeDialog ? h("dialog", { class: "modal-back", "aria-label": title }) :
    h("div", { class: "modal-back" });
  const close = () => nativeDialog ? back.close() : back.remove();
  // An action with a `pending` label cannot be dismissed while it runs, so its outcome stays visible.
  let locked = false;
  const dismissModal = () => { if (!locked) close(); };
  // Toasts stay behind a native dialog, so it shows its own errors.
  const problem = h("p", { class: "notice small", role: "alert" });
  const showError = (e) => {
    if (!nativeDialog) return fail(e);
    problem.textContent = e.message || String(e);
    footer.before(problem);
  };
  // An action with a `confirm` checkbox stays disabled until it is ticked, and one with a `gate`
  // says that its test did not pass. An action with `keep` leaves the dialog open.
  const updates = [];
  const gate = (actions || []).find((a) => a.gate)?.gate;
  const gateNote = gate ? h("span", { class: "save-note", role: "status" }) : null;
  const refresh = () => { updates.forEach((update) => update()); if (gate) Object.assign(gateNote, { textContent: gate.note(), className: `save-note${gate.failed() ? " problem" : ""}` }); };
  const footer = h("footer", {}, gateNote, (actions || []).map((a) => {
    let pending = false;
    const update = () => {
      const state = a.gate?.state();
      button.disabled = pending || (!!a.confirm && !a.confirm.checked);
      if (a.gate) {
        button.textContent = state === "ready" ? a.label : tr`${a.label} untested`;
        button.className = `btn ${state === "ready" ? a.class || "" : ""}`;
      }
    };
    updates.push(update);
    const button = h("button", { class: "btn " + (a.class || ""), onclick: async () => {
      pending = true;
      update();
      problem.remove();
      const lock = (on) => {
        locked = cancel.disabled = on;
        button.textContent = on ? a.pending : a.label;
      };
      if (a.pending) {
        lock(true);
        // A disabled button loses focus, and the dialog would then miss the Escape key.
        heading.focus();
      }
      let failed = false;
      try { await a.onclick(close); if (!a.keep) close(); } catch (e) { failed = true; showError(e); }
      finally {
        pending = false;
        refresh();
        if (a.pending) {
          lock(false);
          if (failed) button.focus();
        }
      }
    } }, a.label);
    a.confirm?.addEventListener("change", update);
    update();
    return button;
  }));
  const cancel = h("button", { class: "btn ghost", onclick: dismissModal }, dismiss || (actions && actions.length ? tr("Cancel") : tr("Close")));
  footer.prepend(cancel);
  if (gate) for (const event of ["input", "change", "click"]) back.addEventListener(event, refresh);
  refresh();
  const heading = h("header", { tabindex: nativeDialog ? -1 : null, autofocus: nativeDialog }, title);
  back.append(h("div", { class: "modal" + (wide ? " wide" : "") }, heading, h("div", { class: "body" }, body), footer));
  back.addEventListener("mousedown", (e) => { if (e.target === back) dismissModal(); });
  document.body.append(back);
  if (nativeDialog) {
    back.addEventListener("close", () => { back.remove(); returnFocus?.focus(); });
    back.addEventListener("cancel", (event) => { if (locked) event.preventDefault(); });
    back.addEventListener("keydown", (event) => {
      // Browsers can close a dialog on a repeated Escape even if its cancel event is prevented.
      if (event.key === "Escape" && locked) event.preventDefault();
      if (event.key !== "Tab") return;
      const controls = [...back.querySelectorAll("a[href], button, input, select, textarea, summary")]
        .filter((control) => !control.disabled && control.getClientRects().length);
      const first = controls[0], last = controls[controls.length - 1];
      if (event.shiftKey ? event.target === first || event.target === heading : event.target === last) {
        event.preventDefault();
        (event.shiftKey ? last : first).focus();
      }
    });
    back.showModal();
    return close;
  }
  const first = back.querySelector("input,textarea,select");
  if (first) first.focus();
  return close;
}
function confirmBox(title, text, label, fn) { modal(title, h("p", {}, text), [{ label, class: "primary", onclick: fn }]); }

// A small popup menu below an element; closes on outside click.
function popup(anchor, content) {
  document.querySelectorAll(".menu").forEach((m) => m.remove());
  const r = anchor.getBoundingClientRect();
  const m = h("div", { class: "menu", style: `left:${Math.min(r.left, innerWidth - 300)}px;top:${r.bottom + 6}px` }, content);
  document.body.append(m);
  if (r.bottom + 6 + m.offsetHeight > innerHeight) m.style.top = `${Math.max(8, r.top - 6 - m.offsetHeight)}px`;
  const off = (e) => { if (!m.contains(e.target) && e.target !== anchor) { m.remove(); document.removeEventListener("mousedown", off); } };
  setTimeout(() => document.addEventListener("mousedown", off), 0);
  m.addEventListener("keydown", (e) => { if (e.key === "Escape") { m.remove(); document.removeEventListener("mousedown", off); anchor.focus(); } });
  const first = m.querySelector("input, button"); if (first) first.focus();
  return () => m.remove();
}

function field(label, input, hint) { return h("div", { class: "field" }, h("label", {}, label), input, hint ? h("div", { class: "hint" }, hint) : null); }
function inp(value, attrs = {}) { return h("input", { type: "text", value: value ?? "", ...attrs }); }
function sel(value, options, attrs = {}) { const s = h("select", attrs, options.map(([v, l]) => h("option", { value: v }, l))); s.value = value ?? ""; return s; }
function checkbox(label, checked, hint, isSwitch = false) {
  const c = h("input", { type: "checkbox", checked, role: isSwitch ? "switch" : null, "aria-label": label });
  const el = h("label", { class: "check" + (isSwitch ? " switch" : "") }, c, h("div", {}, h("div", {}, label), hint ? h("div", { class: "muted small" }, hint) : null));
  el.input = c;
  return el;
}

// ---------- unsaved changes and tests ----------
// Only what differs, also inside of objects, so saving does not undo a change from another page.
function changesOf(before, after) {
  const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
  const plain = (value) => value && typeof value === "object" && !Array.isArray(value);
  return Object.fromEntries(Object.entries(after).filter(([key, value]) => !same(value, before[key]))
    .map(([key, value]) => [key, plain(value) && plain(before[key]) ? changesOf(before[key], value) : value]));
}
function isEmpty(object) { return !Object.keys(object).length; }

// The results of tests on the open page, so that they stay when it is drawn again. Another version of
// the saved settings starts without one.
const testResults = new Map();
function keptTest(id, saved) {
  const version = JSON.stringify([currentOrg, saved]);
  if (testResults.get(id)?.version !== version) testResults.set(id, { version });
  return testResults.get(id);
}

// `connection` returns the entered settings that should be tested before they are saved, or null.
// A person can still save them untested, for example because the other side is offline.
// `kept` holds the result of a test without changes while a page is drawn again. `values` returns
// other entered values that a result depends on.
function testGate(connection, run, kept = {}, values = () => null) {
  let tested = kept.result || null;
  const read = () => {
    try { return JSON.stringify(connection() ?? null); } catch (error) { return `invalid: ${error.message}`; }
  };
  const current = () => read() + JSON.stringify(values());
  const latest = () => (tested?.key === current() ? tested : null);
  const state = () => (read() === "null" ? "ready" : !latest() ? "untested" : latest().error ? "failed" : "ready");
  return {
    state,
    note: () => latest()?.text ?? (state() === "untested" ? tr("Not tested yet") : ""),
    failed: () => !!latest()?.error,
    // The entered values can change during the test, and the result does not apply to those.
    async test() {
      const key = current(), needed = read() !== "null";
      try { tested = { key, text: (await run()) || tr("The test passed.") }; }
      catch (error) { tested = { key, text: error.message || String(error), error: true }; }
      kept.result = needed ? null : tested;
    },
  };
}

// The Save button of a form in the title bar. Saving is possible as soon as something changed. A
// changed connection that did not pass a test is saved with another, plain button. The page puts `testRow` below the fields that the test uses.
function saveBar(content, { changed, save, connection, test, testLabel = tr("Test connection"), testable = () => true, hint = tr("Unsaved changes"), kept, tested, onState }) {
  const testing = tr("Testing…");
  const gate = testGate(connection || (() => null), test, kept, tested);
  const bar = h("div", { class: "save-bar" });
  let busy = "", problem = "";
  const note = h("span", { class: "save-note", role: "status" }), testNote = h("span", { class: "save-note", role: "status" });
  const run = (label, work) => async () => {
    if (busy) return;
    busy = label; problem = "";
    update();
    try { await work(); } catch (error) { problem = error.message || String(error); } finally { busy = ""; update(); }
  };
  const testButton = test ? h("button", { class: "btn", onclick: run(testing, () => gate.test()) }, testLabel) : null;
  const testRow = test ? h("div", { class: "test-row" }, testNote, testButton) : null;
  // Some forms are only saved together with another step, such as turning a plugin on.
  const saveButton = !save ? null : h("button", { class: "btn", onclick: run(tr("Saving…"), async () => {
    // What a person enters while saving would be lost afterwards.
    content.inert = true;
    // Another page can have changed a hidden secret, so earlier results do not count after saving.
    testResults.clear();
    try { await save(); } finally { content.inert = false; }
  }) }, tr("Save"));
  const update = () => {
    const unsaved = changed(), state = gate.state();
    bar.className = `save-bar${unsaved ? " unsaved" : ""}`;
    if (saveButton) {
      saveButton.className = `btn${unsaved && state === "ready" ? " primary" : ""}`;
      saveButton.textContent = unsaved && state !== "ready" ? tr("Save untested") : tr("Save");
      saveButton.disabled = !!busy || !unsaved;
    }
    onState?.(gate.failed() ? "failed" : state);
    if (testButton) testButton.disabled = !!busy || !testable();
    if (testButton) testButton.className = `btn${unsaved && state === "untested" ? " primary" : ""}`;
    note.className = `save-note${problem ? " problem" : ""}`;
    note.textContent = (busy !== testing && busy) || problem || (!unsaved ? "" : state === "untested" ? tr("Not tested yet") : hint);
    testNote.className = `save-note${gate.failed() ? " problem" : ""}`;
    testNote.textContent = busy === testing ? busy : state === "untested" ? "" : gate.note();
    if (testRow) testRow.className = `test-row${busy === testing ? " testing" : testNote.textContent ? " tested" : ""}`;
  };
  bar.append(note, ...[saveButton].filter(Boolean));
  // A page can draw its form again in the same element, which then only listens for the latest one.
  const listening = !!content.saveForm;
  content.saveForm = { edited: () => { problem = ""; update(); }, update };
  if (!listening) {
    for (const event of ["input", "change"]) content.addEventListener(event, () => content.saveForm.edited());
    // Some buttons fill in fields or change a list.
    content.addEventListener("click", () => content.saveForm.update());
  }
  update();
  return Object.assign(bar, { changed, gate, testRow });
}
function tracked(values) { const start = JSON.stringify(values()); return () => JSON.stringify(values()) !== start; }

const MASK = "********";
// A secret stays visible on request until it is saved. A saved one never comes back.
function secretField(input) {
  const button = h("button", { class: "btn sm ghost", type: "button", "aria-label": tr`Show ${input.getAttribute("aria-label") || tr("the entered text")}`, "aria-pressed": "false", onclick: () => {
    const show = input.type === "password";
    input.type = show ? "text" : "password";
    button.textContent = show ? tr("Hide") : tr("Show");
    button.setAttribute("aria-pressed", String(show));
  } }, tr("Show"));
  const update = () => { button.hidden = !input.value || input.value === MASK; };
  input.addEventListener("input", update);
  update();
  return h("span", { class: "secret" }, input, button);
}

// A file input that looks like the other buttons.
function filePicker(input) {
  const name = h("span", { class: "muted small file-name" });
  const update = () => { name.textContent = input.files?.[0]?.name || tr("No file chosen"); };
  input.addEventListener("change", update);
  update();
  return Object.assign(h("span", { class: "file-picker" }, h("label", { class: "btn" }, input, icon("folder"), tr("Choose file")), name), { update });
}

function mailServerNotice() {
  const notice = h("p", { class: "notice" }, trParts`No outgoing mail server is set up, so BillCraft cannot send these emails yet. ${h("a", { href: "#/settings/server", onclick: () => $(".modal-back")?.remove() }, tr("Set it up under Settings → Server"))}.`);
  const show = (settings) => { notice.hidden = !!settings?.smtp?.host; };
  show(S.settings);
  // It may have been set up in another tab.
  api("GET", "/api/settings").then((settings) => { S.settings = settings; show(settings); }, () => {});
  return notice;
}

// Loaded when shown: counting reads every invoice, so it is not part of the polled state.
function pdfTextSummary() {
  const tools = S.state.pdfTools ? tr("Poppler and Tesseract found") : tr("Install Poppler and Tesseract, or set BC_PDF_TOOLS_DIR (the Docker image includes them)");
  const line = h("span", {}, tools);
  api("GET", "/api/pdf-text").then(({ counts = {} }) => {
    const parts = Object.entries({ extracted: (n) => tr`${n} read`, partial: (n) => tr`${n} partly read`, empty: (n) => tr`${n} without text`, pending: (n) => tr`${n} waiting`, failed: (n) => tr`${n} failed`, unavailable: (n) => tr`${n} need the PDF tools` })
      .filter(([k]) => counts[k]).map(([k, label]) => label(counts[k]));
    if (parts.length) line.textContent = tr`${tools}. Invoices: ${parts.join(", ")}`;
  }).catch(() => {});
  return line;
}

const invoicesText = (count) => trn(count, "{0} invoice", "{0} invoices", count);
function rowItem(title, desc, control) { return h("div", { class: "rowi" }, h("div", { class: "t" }, h("div", {}, title), desc ? h("div", { class: "d" }, desc) : null), control); }

const TYPE_LABELS = { invoice: tr("Invoice"), receipt: tr("Receipt"), refund: tr("Credit Note"), outgoing_invoice: tr("Outgoing Invoice"), outgoing_credit_note: tr("Outgoing Credit Note"), other: tr("Other") };
function money(d) {
  if (d.amount == null) return "";
  try { return new Intl.NumberFormat(locale, { style: d.currency ? "currency" : "decimal", currency: d.currency || undefined, minimumFractionDigits: 2 }).format(d.amount); }
  catch { return d.amount.toFixed(2) + " " + (d.currency || ""); }
}
const fmtDate = (s) => { if (!s) return "–"; const d = new Date(s.length === 10 ? s + "T00:00:00" : s); return isNaN(d) ? s : d.toLocaleDateString(locale, { year: "numeric", month: "short", day: "numeric" }); };
const fmtTime = (s) => s ? new Date(s).toLocaleString(locale, { dateStyle: "medium", timeStyle: "short" }) : tr("Never");
function ago(s) {
  if (!s) return tr("never");
  const m = Math.round((Date.now() - new Date(s)) / 60000);
  if (m < 1) return tr("just now"); if (m < 60) return tr`${m} min ago`;
  const hrs = Math.round(m / 60); if (hrs < 48) return tr`${hrs} h ago`;
  return tr`${Math.round(hrs / 24)} days ago`;
}
const providerLabel = (d) => d.provider === "test" ? tr("Test invoice") : d.provider === "email" ? tr("Email Invoice") : d.provider === "local" ? tr("Imported Document") : d.provider === "scan" ? tr("Scanned invoice") : (S.plugins.find((p) => p.id === d.provider)?.name || d.provider);
const AV_COLORS = ["#f97316", "#0ea5e9", "#8b5cf6", "#ef4444", "#14b8a6", "#eab308", "#ec4899", "#22c55e"];
const missingFavicons = new Set();
function avatar(name, cls, website) {
  const n = (name || "").trim() || "?";
  let hsh = 0; for (const c of n) hsh = (hsh * 31 + c.charCodeAt(0)) >>> 0;
  const col = AV_COLORS[hsh % AV_COLORS.length];
  const badge = h("span", { class: cls || "mini-avatar", style: `background:${col}22;color:${col}` }, n[0].toUpperCase());
  if (!website) return badge;
  let site;
  try { site = new URL(website); } catch { return badge; }
  if (site.protocol !== "https:" && site.protocol !== "http:") return badge;
  const src = `https://${site.hostname}/favicon.ico`;
  if (missingFavicons.has(src)) return badge;
  const img = h("img", { class: "avatar-icon", alt: "", loading: "lazy", referrerpolicy: "no-referrer" });
  img.addEventListener("load", () => { badge.replaceChildren(img); }, { once: true });
  img.addEventListener("error", () => { missingFavicons.add(src); img.remove(); }, { once: true });
  badge.append(img);
  img.src = src;
  return badge;
}
function integrationAvatar(integration, cls) {
  if (["email", "test"].includes(integration.kind)) return h("span", { class: "mini-avatar", style: cls ? "width:30px;height:30px" : null }, icon(integration.kind === "test" ? "flask" : "mail"));
  const plugin = S.plugins.find((p) => p.id === integration.plugin_id);
  return avatar(integration.name, cls, plugin?.homepage);
}
function vendorWebsite(vendor) {
  const domain = vendor?.domains?.[0]?.trim();
  return vendor?.website || (domain ? `https://${domain}` : undefined);
}
function invoiceAvatar(doc) {
  const plugin = S.plugins.find((p) => p.id === doc.provider);
  const vendor = S.vendors.find((v) => v.id === doc.vendor_id);
  return avatar(doc.vendor, undefined, plugin?.homepage || vendorWebsite(vendor));
}

// ---------- who is signed in ----------
// The server checks every request. This only hides what it would refuse.
const ROLES = ["reader", "editor", "admin"];
// States that the server names with a single word.
const STATES = { completed: tr("completed"), failed: tr("failed"), pending: tr("pending"), processing: tr("processing"), queued: tr("queued"), running: tr("running"), done: tr("done"), skipped: tr("skipped"), stopped: tr("stopped"), draft: tr("draft"), posted: tr("posted"), cancelled: tr("cancelled") };
const ROLE_LABELS = { admin: tr("Administrator"), editor: tr("Editor"), reader: tr("Read only") };
let account = { role: "admin", people: false, person: null };
const can = (role) => ROLES.indexOf(S.state?.role || account.role) >= ROLES.indexOf(role);
/** A link to a page for administrators. Others see only its text. */
const adminLink = (href, label) => can("admin") ? h("a", { href }, label) : label;
const only = (role, element) => can(role) ? element : null;
/** Whether the person has a right to settings, such as "tags:change". Administrators have all of them. */
const may = (right) => can("admin") || !!S.state?.rights?.includes(right);
/** The settings pages that one of these rights opens. All others are for administrators. */
const PAGE_RIGHTS = {
  general: ["organizations:read"], tags: ["tags:change", "rules:change"],
  "erp-mappings": ["mappings:read"], "erp-sync": ["mappings:read"], "erp-vendors": ["mappings:read"],
  plugins: ["plugins:read"], "provider-plugins": ["plugins:read"], "exporter-plugins": ["plugins:read"], plugin: ["plugins:read"],
};
const opens = (page) => can("admin") || Object.hasOwn(PAGE_RIGHTS, page) && PAGE_RIGHTS[page].some(may);
/** The address of the first settings page that the person can open, if any. */
const settingsStart = () => {
  const page = ["general", ...Object.keys(PAGE_RIGHTS)].find(opens);
  if (page) return "#/settings/" + page;
  return may("integrations:read") && S.integrations?.length ? "#/integration/" + S.integrations[0].id : undefined;
};
/** The controls of a form. People who may only read can use those with `data-reads`, which only show something. */
const editable = (...content) => lockedUnless(can("editor"), ...content);
function lockedUnless(allowed, ...content) {
  if (allowed) return content;
  const form = h("div", { class: "read-only" }, content);
  const lock = () => {
    for (const control of form.querySelectorAll("input:enabled, select:enabled, textarea:enabled, button:enabled")) {
      if (!control.closest("[data-reads]")) control.disabled = true;
    }
  };
  lock();
  // Some parts arrive or change later.
  new MutationObserver(lock).observe(form, { childList: true, subtree: true, attributeFilter: ["disabled"] });
  return form;
}
/** Tells what is missing in the settings, and opens them for people who may change them. */
function needsSettings(message, path) {
  if (!opens(path.split("/")[2])) return toast(tr`${message}. Ask an administrator`, true);
  toast(message, true);
  location.hash = path;
}

// ---------- state ----------
const S = { state: null, docs: [], vendors: [], integrations: [], plugins: [], pluginSources: [], destinations: [], tags: { groups: [], tags: [], shares: [] }, tagCounts: { groups: [] }, rules: [], settings: null, orgs: [], run: null, ui: {
  search: "", period: "all", group: "date", vendor: "", integration: "", tagFilter: [], tagMode: "all", missing: "", scope: null, dropped: null, selected: null, checked: new Set(), liveFor: null, collectAll: false, pluginTab: "all", integTab: "autofill",
  inboxInvoiceDrafts: new Map(),
} };
const SOURCES = { state: "/api/state", docs: "/api/documents", missedMails: "/api/missed-mails", vendors: "/api/vendors", integrations: "/api/integrations", plugins: "/api/plugins", pluginSources: "/api/plugin-sources", destinations: "/api/destinations", tags: "/api/tags", tagCounts: "/api/tag-groups", rules: "/api/tagging-rules", settings: "/api/settings", orgs: "/api/orgs", run: "/api/run" };
async function reload(...what) {
  const keys = what.length ? what : Object.keys(SOURCES);
  const org = currentOrg;
  const requested = keys.filter((key) => key === "docs" ? usesFullDocumentList() : key !== "pluginSources" || may("plugins:read"));
  // Counts change with tags and the listed invoice population (upload, accept, delete, restore).
  // Refresh even when this page skips the full document list; state-only polling stays cheap.
  if ((keys.includes("docs") || keys.includes("tags")) && !requested.includes("tagCounts")) requested.push("tagCounts");
  if (keys.includes("docs") && !requested.includes("missedMails")) requested.push("missedMails");
  const vals = await Promise.all(requested.map((key) => api("GET", SOURCES[key])));
  if (org !== currentOrg) return;
  if (keys.includes("docs")) invoiceResults = null;
  requested.forEach((key, i) => (S[key] = vals[i]));
  if (requested.includes("plugins")) usePluginMessages(S.plugins);
  // An older state must not undo a switch to another organization.
  if (requested.includes("state") && S.state && S.state.orgId !== currentOrg) { currentOrg = S.state.orgId; localStorage.setItem("billcraft-org", currentOrg); }
  if (keys.includes("settings")) applyTheme(S.settings.theme);
  // The state says what a person may see, so the first load does not ask for the sources yet.
  if (requested.includes("state") && !requested.includes("pluginSources") && !S.pluginSources.length && may("plugins:read")) await reload("pluginSources");
}
async function switchOrg(id, open = true) {
  currentOrg = id; localStorage.setItem("billcraft-org", id);
  S.ui.selected = null; S.ui.editing = null; S.ui.checked.clear(); S.ui.invoiceOffset = 0; S.ui.scope = null;
  S.ui.collectAll = false;
  // Tags, groups, vendors and integrations belong to one organization, so their filters go; the
  // search and the period can apply to any.
  applyFilters({ ...currentFilters(), vendor: "", integration: "", tagFilter: [], tagMode: "all", missing: "" });
  await reload();
  if (!open) return;
  const target = hashFromFilters(S.ui);
  if (location.hash === target) render(); else location.hash = target;
}
function applyTheme(t) {
  const dark = t === "dark" || (t !== "light" && window.matchMedia("(prefers-color-scheme: dark)").matches);
  document.documentElement.dataset.theme = dark ? "dark" : "light";
  const link = document.querySelector("link[rel=icon]");
  if (link) link.href = instancePath(iconUrl());
}
// The app icon: green, or grey / purple in their dark or light version to match the theme.
function iconUrl(choice) {
  const icon = choice || S.settings?.app_icon || S.state?.appIcon || "green";
  if (icon === "green") return "/icon/green.png";
  const dark = document.documentElement.dataset.theme === "dark";
  return `/icon/${icon}-${dark ? "dark" : "light"}.png`;
}

// ---------- routing ----------
// The invoice list carries its filters as a query in the hash (#/invoices?tags=...), so the page
// part stops at the question mark.
const parts = () => location.hash.replace(/^#\/?/, "").split("?")[0].split("/");
function usesFullDocumentList() {
  const [page, section] = parts();
  return ["inbox", "vendors", "deleted", "open"].includes(page) || (page === "settings" && ["vendors", "export"].includes(section));
}
window.addEventListener("hashchange", async () => {
  testResults.clear();
  try {
    if (await openFromErp()) return;
    S.ui.opened = null;
    if (usesFullDocumentList()) await reload("docs");
    applyHash();
    render();
    if (["settings", "integration"].includes(parts()[0])) await refreshDestinations();
  } catch (error) { fail(error); }
});

// A link from the BillCraft page in the ERP, or to one entry: #/open/<organization>/<section>/<entry>. It replaces
// itself in the history, so the Back button does not lead here again.
let switching = null;
async function openFromErp() {
  const [page, org, section, id] = parts().map(decode);
  // Another page must not show what is still loaded from the previous organization.
  if (page !== "open") await switching?.catch(() => {});
  if (page !== "open" || !S.state) return false;
  const asked = location.hash;
  const show = (hash) => { history.replaceState(null, "", hash); applyHash(); render(); return true; };
  if (!S.orgs.some((known) => known.id === org)) {
    toast(tr("This organization is not in this BillCraft"), true);
    return show("#/invoices");
  }
  if (org !== currentOrg) {
    const own = switching = switchOrg(org, false).finally(() => { if (switching === own) switching = null; });
  }
  await switching;
  await reload("docs");
  // The person has already gone somewhere else.
  if (location.hash !== asked) return true;
  if (section === "inbox" || section === "invoices" && id) {
    const doc = id && S.docs.find((entry) => entry.id === id);
    if (doc && !doc.deleted_at && doc.status === "pending") inboxView = { org, selected: id, reviewing: true, listTop: 0, sourceKey: "all", others: notAnInvoice(doc) };
    else if (doc && !doc.deleted_at && doc.status === "accepted") {
      if (section === "inbox") toast(tr("This invoice was already reviewed"));
      S.ui.selected = id; S.ui.scope = null;
      applyFilters({ ...currentFilters(), search: doc.invoice_id || "", period: "all", vendor: "", integration: "", tagFilter: [], tagMode: "all", missing: "" });
      return show(hashFromFilters(S.ui));
    } else if (id) toast(doc?.status === "ignored" || doc?.deleted_at ? tr("This invoice was ignored or deleted") : tr("This invoice is no longer in BillCraft"), true);
    return show(section === "inbox" || doc?.status === "pending" && !doc.deleted_at ? "#/inbox" : "#/invoices");
  }
  S.ui.opened = id ? { org, section, id } : null;
  if (section === "erp_records") {
    show("#/settings/erp-sync");
    await refreshDestinations();
    return true;
  }
  if (section === "vendors") return show("#/settings/erp-vendors");
  if (section === "issues") {
    S.ui.attention = null;
    return show("#/attention");
  }
  return show("#/invoices");
}
// Shows the entry of a list that a link asked for, once.
const openedEntry = (section) => S.ui.opened?.org === currentOrg && S.ui.opened.section === section ? S.ui.opened.id : null;
function showOpened(section, list, solved) {
  const id = openedEntry(section);
  if (!id) return;
  S.ui.opened = null;
  const row = [...list.querySelectorAll("[data-entry]")].find((entry) => entry.dataset.entry === id);
  if (!row) { toast(solved); return; }
  row.classList.add("opened");
  row.tabIndex = -1;
  row.scrollIntoView({ block: "center" });
  row.focus({ preventScroll: true });
}

// ---------- invoice filters in the URL ----------
// The filters live in the hash, so a reload, a copied link and the Back button restore the same
// list. The export check's invoice ids stay in memory: they are too long for a URL and only
// meaningful right after an export.
const FILTER_KEYS = ["q", "period", "view", "vendor", "integration", "tags", "tag_mode", "missing", "untagged", "accepted"];
const decode = (s) => { try { return decodeURIComponent(s); } catch { return s; } };

function parseFilterQuery(hash) {
  const out = {};
  for (const part of ((hash || "").split("?")[1] || "").split("&")) {
    const at = part.indexOf("=");
    if (at <= 0) continue;
    const key = decode(part.slice(0, at));
    if (FILTER_KEYS.includes(key)) out[key] = decode(part.slice(at + 1));
  }
  return out;
}

// URL filters to the invoice list's state. Tags, groups, vendors and integrations that no longer
// exist (or belong to another organization) are dropped and reported, never silently widened.
function filtersFromHash(hash, catalog) {
  const p = parseFilterQuery(hash);
  const dropped = { tags: 0, groups: 0, vendors: 0, integrations: 0, period: 0 };
  const known = (items, id) => !!id && (items || []).some((x) => x.id === id);
  const tagIds = [...new Set((p.tags || "").split(",").map((s) => s.trim()).filter(Boolean))];
  const tags = tagIds.filter((id) => known(catalog.tags, id));
  dropped.tags = tagIds.length - tags.length;
  const group = known(catalog.groups, p.missing) ? p.missing : "";
  if (p.missing && !group) dropped.groups = 1;
  const period = p.period && /^\d{4}-\d{2}$/.test(p.period) ? p.period : "all";
  if (p.period && period === "all") dropped.period = 1;
  const sourceIds = (value, items, key) => {
    const ids = [...new Set((value || "").split(",").map((id) => id.trim()).filter(Boolean))];
    const valid = ids.filter((id) => known(items, id));
    dropped[key] = ids.length - valid.length;
    return valid.join(",");
  };
  const vendor = sourceIds(p.vendor, catalog.vendors, "vendors");
  const integration = sourceIds(p.integration, catalog.integrations, "integrations");
  return {
    filters: {
      search: p.q || "", period, group: p.view === "session" ? "session" : "date",
      vendor, integration, tagFilter: tags, tagMode: p.tag_mode === "any" ? "any" : "all",
      missing: group ? "group:" + group : (p.untagged === "1" ? "untagged" : ""),
      autoAccepted: p.accepted === "auto",
    },
    dropped,
  };
}

function hashFromFilters(f) {
  const query = [];
  const add = (key, value) => { if (value) query.push(`${key}=${encodeURIComponent(value)}`); };
  add("q", f.search);
  add("period", f.period === "all" ? "" : f.period);
  add("view", f.group === "session" ? "session" : "");
  add("vendor", f.vendor);
  add("integration", f.integration);
  add("tags", f.tagFilter.join(","));
  add("tag_mode", f.tagFilter.length > 1 && f.tagMode === "any" ? "any" : "");
  add("missing", f.missing.startsWith("group:") ? f.missing.slice(6) : "");
  add("untagged", f.missing === "untagged" ? "1" : "");
  add("accepted", f.autoAccepted ? "auto" : "");
  return "#/invoices" + (query.length ? "?" + query.join("&") : "");
}

function droppedNote(dropped) {
  const names = {
    tags: (n) => trn(n, "{0} tag", "{0} tags", n), groups: (n) => trn(n, "{0} group", "{0} groups", n),
    vendors: (n) => trn(n, "{0} vendor", "{0} vendors", n), integrations: (n) => trn(n, "{0} integration", "{0} integrations", n),
    period: () => tr("a period"),
  };
  const parts = Object.keys(names).filter((key) => dropped[key]).map((key) => names[key](dropped[key]));
  return parts.length ? tr`Removed filters from this link that no longer exist: ${parts.join(", ")}.` : null;
}

// ---------- invoice filters in the app ----------
function currentFilters() {
  const u = S.ui;
  return { search: u.search, period: u.period, group: u.group, vendor: u.vendor, integration: u.integration, tagFilter: u.tagFilter, tagMode: u.tagMode, missing: u.missing, autoAccepted: !!u.autoAccepted };
}
function filterCatalog() {
  return { tags: S.tags.tags, groups: S.tags.groups, vendors: S.vendors || [], integrations: S.integrations || [] };
}
function applyFilters(f) {
  const u = S.ui;
  u.search = f.search; u.period = f.period; u.group = f.group; u.vendor = f.vendor;
  u.integration = f.integration; u.tagFilter = f.tagFilter; u.tagMode = f.tagMode; u.missing = f.missing; u.autoAccepted = !!f.autoAccepted;
}
// Adopt the filters in the hash; a reload, a shared link and the Back button all land here.
function applyHash() {
  if (!S.state) return;
  const [page] = parts();
  if (page && page !== "invoices") return;
  const { filters, dropped } = filtersFromHash(location.hash, filterCatalog());
  applyFilters(filters);
  S.ui.invoiceOffset = 0;
  S.ui.checked.clear();
  S.ui.dropped = droppedNote(dropped);
  // Write back without the ids that no longer exist, so the URL stops carrying them.
  const normalized = hashFromFilters(S.ui);
  if (normalized !== location.hash) history.replaceState(null, "", normalized);
}
// A control changed a filter. A changed hash renders through the hashchange handler; typing
// replaces the current history entry instead of filling it up.
function setFilters(patch, opts = {}) {
  applyFilters({ ...currentFilters(), ...patch });
  S.ui.invoiceOffset = 0; S.ui.checked.clear(); S.ui.dropped = null;
  const target = hashFromFilters(S.ui);
  if (target === location.hash) { renderWithSearchFocus(); return; }
  if (opts.replace) { history.replaceState(null, "", target); renderWithSearchFocus(); }
  else location.hash = target;
}
// Open the invoice list on a whole new set of filters, for example an integration's invoices.
function goToInvoices(filters) {
  applyFilters({ ...currentFilters(), autoAccepted: false, ...filters });
  S.ui.invoiceOffset = 0; S.ui.checked.clear(); S.ui.dropped = null;
  const target = hashFromFilters(S.ui);
  if (location.hash === target) render(); else location.hash = target;
}

// The address of the page on the screen. A new one needs some time if its data has to load first.
let shownHash = "";
function render() {
  if (loginVisible) return;
  const [a, b, c, d] = parts();
  const inboxList = $(".inbox-list");
  if (inboxList?.clientHeight && inboxList.dataset.org === inboxView.org) {
    inboxView.listTop = inboxList.scrollTop;
  }
  const previousReview = $(".inbox-review");
  const previousPane = previousReview && $(".pane", previousReview);
  const previousScroller = previousPane && reviewScroller(previousPane);
  const reviewTop = previousScroller?.inboxScrollTarget ?? previousScroller?.scrollTop ?? 0;
  document.querySelectorAll(".menu").forEach((m) => m.remove());
  let view;
  try {
    if ((a === "settings" && b !== "vendors" && !opens(b || "general") || a === "orgs" && !may("organizations:read") || a === "integration" && !may("integrations:read"))) view = mainShell(noAccessPage());
    else if (a === "account") view = mainShell(accountPage());
    else if (a === "orgs") view = orgsPage();
    else if (a === "vendors" || (a === "settings" && b === "vendors")) view = mainShell(vendorsPage());
    else if (a === "settings") view = settingsShell(...settingsRoute(b, c, d));
    else if (a === "inbox") view = mainShell(inboxPage(), "inbox-shell");
    else if (a === "collect") view = mainShell(collectPage());
    else if (a === "deleted") view = mainShell(deletedPage());
    else if (a === "attention") view = mainShell(attentionPage());
    else if (a === "payments") view = mainShell(can("editor") ? paymentsPage() : noAccessPage());
    else if (a === "integration") view = settingsShell("integration", b);
    else view = invoicesView();
  } catch (e) {
    console.error(e);
    view = h("div", { class: "boot" }, tr`Something went wrong: ${e.message}`);
  }
  $("#root").replaceChildren(view);
  shownHash = location.hash;
  drawInvoiceWindow(!a || a === "invoices");
  if (openViewer && !openViewer.element.isConnected) openViewer.leave();
  if (a === "inbox") {
    const list = $(".inbox-list", view);
    if (list?.clientHeight) list.scrollTop = inboxView.listTop;
    const review = $(".inbox-review", view);
    if (reviewTop > 0 && review && previousReview?.dataset.invoice === review.dataset.invoice
      && previousReview.dataset.org === review.dataset.org) {
      restoreInboxReviewScroll(reviewScroller($(".pane", review)), reviewTop);
    }
    if (previousReview && !review) {
      const target = $('.inbox-open[aria-current="true"]', view) || list || $(".page-head h1", view);
      target?.focus({ preventScroll: true });
    }
  }
  document.title = "BillCraft";
}

// ---------- main sidebar ----------
function sideNavLink(href, ic, label, active, badge, onclick) {
  return h("a", { href, class: active ? "active" : "", onclick }, ic, h("span", { class: "label" }, label), badge);
}
function integrationDot(i) {
  const st = i.last_run?.status;
  const running = S.run?.running && S.run.run?.items?.some((x) => x.integration_id === i.id && ["checking", "collecting", "sign_in", "options", "choosing"].includes(x.status));
  const color = running ? "var(--green)" : missingPlugin("collector", i.plugin_id) ? "var(--amber)" : st === "failed" ? "var(--red)" : ["needs_sign_in", "needs_choice"].includes(st) ? "var(--amber)" : "transparent";
  return h("span", { class: "status-dot" + (running ? " pulse" : ""), style: `background:${color}` });
}
// Export destinations in the settings sidebar, the counterpart of the integrations.
function destinationNav() {
  const exporters = exporterDefinitions();
  const entry = (d) => {
    const installed = exporters.has(d.exporter_id);
    const [state, color] = !installed ? [tr("Exporter not installed"), "var(--amber)"]
      : d.exporter_error ? [serverText(d.exporter_error), "var(--amber)"]
      : d.failed_exports ? [trn(d.failed_exports, "{0} failed export", "{0} failed exports", d.failed_exports), "var(--red)"]
        : d.enabled ? [tr("On"), "var(--green)"] : [tr("Off"), "var(--muted-fg)"];
    const name = d.name || exporters.get(d.exporter_id)?.name || d.exporter_id;
    // Without its exporter a destination has no settings, so the link leads to the Export page.
    return h("a", { href: "#/settings/export", title: `${name}: ${state}`, onclick: (event) => { if (installed) { event.preventDefault(); editDestination(S.destinations.find((x) => x.id === d.id) || d); } } },
      icon("upload"), h("span", { class: "label" }, name), h("span", { class: "status-dot", role: "img", "aria-label": state, style: `background:${color}` }));
  };
  return h("div", { class: "side-destinations" },
    h("div", { class: "side-head" }, h("span", {}, tr`Your Destinations (${S.destinations.length})`), h("button", { class: "icon-btn", style: "width:24px;height:24px", title: tr("Add Destination"), "aria-label": tr("Add Destination"), onclick: (e) => addDestinationMenu(e.currentTarget) }, icon("plus"))),
    S.destinations.map(entry));
}
function newDestination(definition) {
  editDestination({ type: definition.id, exporter_id: definition.id, name: pluginText(definition.name, definition), fields: {} }, true);
}
function addDestinationMenu(anchor) {
  const close = popup(anchor, [
    [...exporterDefinitions().values()].map((definition) => h("button", { class: "mi", onclick: () => { close(); newDestination(definition); } }, avatar(definition.name), pluginText(definition.name, definition))),
    h("hr"),
    h("button", { class: "mi muted", onclick: () => { close(); location.hash = "#/settings/plugins/exporter"; } }, icon("box"), tr("Find more exporters")),
  ]);
}
// Exports run in the background, so their results are read again while the sidebar is visible.
// Only the section itself is replaced, and only when it changed, so forms and focus stay.
async function refreshDestinations() {
  await reload("destinations");
  const shown = $(".side-destinations"), next = destinationNav();
  if (!shown || shown.outerHTML === next.outerHTML) return;
  const focusable = (section) => [...section.querySelectorAll("a, button")];
  const focused = focusable(shown).indexOf(document.activeElement);
  shown.replaceWith(next);
  if (focused >= 0) focusable(next)[focused]?.focus();
}

// Required tag groups come with a shortcut to the invoices still missing their tag, with how
// many there are. Optional groups stay reachable through "Missing tag in…".
function missingGroupLinks(a) {
  const groups = (S.tagCounts?.groups || []).filter((g) => g.requirement !== "optional");
  if (!groups.length) return null;
  const missing = parseFilterQuery(location.hash).missing;
  return [
    h("div", { class: "side-head" }, h("span", {}, tr("Missing tags"))),
    groups.map((g) => sideNavLink("#/invoices?missing=" + encodeURIComponent(g.id), icon("tag"), tr`Missing ${g.name}`,
      missing === g.id && (!a || a === "invoices"),
      h("span", { class: "badge" + (g.missing ? " amber" : ""), title: trn(g.missing, "{0} invoice is missing a {1} tag", "{0} invoices are missing a {1} tag", g.missing, g.name) }, g.missing),
      (e) => {
        if (e.button !== 0 || e.ctrlKey || e.metaKey || e.shiftKey || e.altKey) return;
        // This shortcut covers the whole organization, even after an export check.
        S.ui.scope = null;
        if (location.hash === "#/invoices?missing=" + encodeURIComponent(g.id)) render();
      })),
  ];
}
function invoiceSourceFilters() {
  const selected = (key) => (S.ui[key] || "").split(",").filter(Boolean);
  const toggle = (key, id, checked) => {
    const ids = new Set(selected(key));
    if (checked) ids.add(id); else ids.delete(id);
    setFilters({ [key]: [...ids].join(",") });
  };
  const row = (key, item, image, settings) => {
    const checked = selected(key).includes(item.id);
    return h("div", { class: "source-filter-row" + (checked ? " active" : "") },
      h("label", { class: "item" },
        h("input", { type: "checkbox", checked, "aria-label": key === "vendor" ? tr`Filter by vendor ${item.name}` : tr`Filter by integration ${item.name}`,
          onchange: (e) => toggle(key, item.id, e.target.checked) }),
        image, h("span", { class: "label", title: item.name }, item.name)),
      settings);
  };
  return h("div", { class: "source-filters" },
    S.integrations.map((i) => row("integration", i,
      integrationAvatar(i),
      may("integrations:read") ? h("a", { class: "icon-btn source-settings", href: "#/integration/" + i.id, title: tr`Settings for ${i.name}`, "aria-label": tr`Settings for ${i.name}` }, integrationDot(i), icon("gear")) : integrationDot(i))),
    S.settings?.show_vendor_filters !== false && S.vendors.length ? h("div", { class: "side-head" }, tr("Vendors")) : null,
    S.settings?.show_vendor_filters !== false ? S.vendors.map((v) => row("vendor", v, null, null)) : null,
    S.ui.integration || S.ui.vendor ? h("button", { class: "btn sm ghost", style: "margin:6px 10px", onclick: () => setFilters({ integration: "", vendor: "" }) }, tr("Clear source filters")) : null);
}
function mainSidebar() {
  const c = S.state?.counts || {};
  const [a] = parts();
  const addBtn = h("button", { class: "icon-btn", title: tr("Add Integration"), onclick: (e) => addIntegrationMenu(e.currentTarget) }, icon("plus", "ico"));
  const orgBtn = h("button", { class: "org-switch", onclick: (e) => orgMenu(e.currentTarget) }, h("span", { class: "label" }, S.state?.organization || ""), icon("updown"));
  return h("aside", { class: "side" },
    settingsStart() || may("integrations:change") ? h("div", { class: "side-top" }, may("integrations:change") ? addBtn : null, settingsStart() && h("button", { class: "icon-btn", title: tr("Settings"), onclick: () => (location.hash = settingsStart()) }, icon("gear", "ico"))) : null,
    orgBtn,
    h("nav", { class: "side-nav" },
      sideNavLink("#/invoices", icon("stack"), tr("All Invoices"), (!a || a === "invoices") && !S.ui.integration && !S.ui.vendor),
      sideNavLink("#/inbox", icon("inbox"), tr("Inbox"), a === "inbox", c.inbox ? h("span", { class: "badge amber" }, c.inbox) : null),
      sideNavLink("#/attention", icon("alert"), tr("Open Issues"), a === "attention"),
      only("editor", sideNavLink("#/payments", icon("bank"), tr("Pay Invoices"), a === "payments")),
      sideNavLink("#/vendors", icon("users"), tr("Vendors"), a === "vendors" || (a === "settings" && parts()[1] === "vendors")),
      sideNavLink("#/collect", icon("radar"), tr("Collect"), a === "collect", S.state?.running ? h("span", { class: "badge green" }, tr("Running")) : null),
      missingGroupLinks(a),
      h("div", { class: "side-head side-integrations" }, h("span", {}, tr`Your Integrations (${S.integrations.length})`), may("integrations:change") ? h("button", { class: "icon-btn", style: "width:24px;height:24px", title: tr("Add Integration"), onclick: (e) => addIntegrationMenu(e.currentTarget) }, icon("plus")) : null),
      invoiceSourceFilters(),
      S.integrations.length || !may("integrations:change") ? null : h("div", { class: "muted small", style: "padding:4px 10px" }, tr("Start syncing your email account, or add a web portal.")),
    ),
    h("div", { class: "side-nav", style: "flex:none;padding-bottom:6px" }, sideNavLink("#/deleted", icon("trash"), tr("Recently Deleted"), a === "deleted", c.deleted ? h("span", { class: "badge" }, c.deleted) : null)),
    S.state?.credentialStorage?.unreadable.length || S.state?.credentialStorage?.status === "locked"
      ? h("a", { class: "notice", style: "margin:0 10px 8px", href: "#/settings/server" }, S.state.credentialStorage.unreadable.length ? tr("Some saved credentials cannot be read") : tr("Credentials cannot be saved")) : null,
    guideOffer(),
    h("div", { class: "side-release" }, newerReleaseNotice(S.state?.newerRelease)),
    h("div", { class: "side-foot" }, h("img", { src: iconUrl(), alt: "" }), S.state?.person ? h("a", { href: "#/account", style: "flex:1;min-width:0;text-decoration:none;color:inherit", title: tr("Your account") }, h("b", {}, S.state.person.name), h("div", { class: "muted small" }, ROLE_LABELS[S.state.role]))
        : h("div", { style: "flex:1" }, h("b", {}, "BillCraft"), h("div", { class: "muted small" }, S.state?.schedule?.enabled ? tr`Collects every ${S.state.schedule.every_hours} h` : tr("Automatic collecting off"))),
      guideButton(),
      S.state?.passwordProtected ? h("button", { class: "btn sm ghost", onclick: signOut }, tr("Sign out")) : null));
}
function mainShell(content, className = "") { return h("div", { class: `shell ${className}`.trim() }, mainSidebar(), content); }

function orgMenu(anchor) {
  popup(anchor, [
    h("div", { class: "mh" }, tr("Your organizations")),
    S.orgs.map((o) => h("div", { class: "mi" + (o.id === currentOrg ? " on" : ""), onclick: () => switchOrg(o.id) }, avatar(o.name), h("span", { style: "flex:1" }, o.name), h("span", { class: "muted small" }, o.invoices))),
    may("organizations:read") ? [h("hr"),
      h("div", { class: "mi", onclick: () => { location.hash = "#/orgs"; } }, icon("grid"), tr("Manage organizations")),
      may("organizations:change") ? h("div", { class: "mi", onclick: () => newOrgDialog() }, icon("plus"), tr("Create New Organization")) : null] : null,
  ]);
}

function addIntegrationMenu(anchor) {
  const search = inp("", { placeholder: tr("Search plugins...") });
  const list = h("div");
  let close;
  const draw = () => {
    const q = search.value.toLowerCase();
    const plugins = S.plugins.filter((p) => isInvoiceCollector(p) && (p.name + p.id).toLowerCase().includes(q));
    const rows = [h("div", { class: "mh" }, tr("Popular"))];
    if (`email ${tr("Email")}`.toLowerCase().includes(q)) {
      rows.push(h("div", { class: "mi", onclick: () => { close(); newEmailIntegration(); } }, h("span", { class: "mini-avatar" }, icon("mail")), tr("Email")));
    }
    if (`test invoices ${tr("Test invoices")}`.toLowerCase().includes(q)) {
      rows.push(h("div", { class: "mi", onclick: () => { close(); newTestIntegration(); } }, h("span", { class: "mini-avatar" }, icon("flask")), tr("Test invoices")));
    }
    list.replaceChildren(
      ...rows,
      ...plugins.map((p) => h("div", { class: "mi", onclick: () => { close(); newPluginIntegration(p); } }, avatar(p.name, undefined, p.homepage), h("div", {}, p.name, h("div", { class: "muted small" }, serverText(p.file_path))))),
      ...can("admin") ? [h("hr"),
        h("div", { class: "mi muted", onclick: () => { close(); S.ui.pluginTab = "official"; location.hash = "#/settings/plugins/collector"; } }, icon("box"), tr("Find more plugins"))] : [],
    );
  };
  search.addEventListener("input", draw);
  draw();
  close = popup(anchor, [search, list]);
}

// ---------- invoices (three columns) ----------
function periodKey(d) { return (d.date || "").slice(0, 7); }
function periodLabel(k) { const [y, m] = k.split("-"); return new Date(+y, +m - 1, 1).toLocaleDateString(locale, { month: "long", year: "numeric" }); }

let invoiceResults = null;
// The invoice shown before the list changed, and the page it was on, so classifying an invoice
// that then leaves a filtered list moves on to the next one.
let shownInvoices = { key: "", ids: [] };

// Tag filters: tags the invoices have, a group they have no tag from ("group:<id>") or no tags
// at all ("untagged"), and the invoices an export check reported. Deleted tags and groups drop out.
function tagFilterState() {
  const u = S.ui;
  const tags = u.tagFilter.filter((id) => tagById(id));
  const group = u.missing.startsWith("group:") ? S.tags.groups.find((g) => "group:" + g.id === u.missing) : null;
  if (u.missing.startsWith("group:") && !group) u.missing = "";
  return { tags, group, untagged: u.missing === "untagged", scope: u.scope };
}

function invoiceQuery() {
  const u = S.ui;
  const f = tagFilterState();
  return {
    search: u.search, period: u.period === "all" ? "" : u.period,
    vendors: (u.vendor || "").split(",").filter(Boolean), integrations: (u.integration || "").split(",").filter(Boolean), session: u.group === "session",
    offset: u.invoiceOffset || 0,
    tags: f.tags, tag_mode: u.tagMode, missing: f.group?.id || "", untagged: f.untagged, auto_accepted: !!u.autoAccepted,
    ids: f.scope ? f.scope.ids : null,
  };
}

// Draws the same page again without moving it.
function renderInPlace() {
  const scrollers = () => [...document.querySelectorAll(".main,.page,.col-body,.pane")];
  const tops = scrollers().map((el) => el.keptTop ?? el.scrollTop);
  const logs = () => [...document.querySelectorAll(".log[data-log]")];
  const logTops = new Map(logs().map((el) => [el.dataset.log, el.scrollTop]));
  render();
  logs().forEach((el) => { el.scrollTop = logTops.get(el.dataset.log) || 0; });
  scrollers().forEach((el, k) => { if (tops[k]) keepScrollTop(el, tops[k]); });
}
/** Scrolls there, also if the page is still too short because a part of it loads later. */
function keepScrollTop(el, top) {
  el.scrollTop = top;
  if (el.scrollTop >= top - 1) return;
  el.keptTop = top;
  const moved = ["wheel", "touchstart", "pointerdown", "keydown"];
  const stop = () => {
    delete el.keptTop;
    grown.disconnect();
    clearTimeout(timer);
    moved.forEach((type) => el.removeEventListener(type, stop));
  };
  const grown = new MutationObserver(() => { el.scrollTop = top; if (el.scrollTop >= top - 1) stop(); });
  grown.observe(el, { childList: true, subtree: true });
  moved.forEach((type) => el.addEventListener(type, stop, { passive: true }));
  const timer = setTimeout(stop, 5000);
}

function renderWithSearchFocus(draw = render) {
  const active = document.activeElement;
  const searching = active?.placeholder === tr("Search invoices");
  const draft = searching ? active.value : null;
  const start = active?.selectionStart, end = active?.selectionEnd;
  draw();
  if (searching) {
    const search = $(`input[placeholder="${tr("Search invoices")}"]`);
    if (search) {
      search.value = draft;
      search.focus();
      search.setSelectionRange(start, end);
    }
  }
}

function invoicePage() {
  const query = invoiceQuery();
  const key = currentOrg + "\n" + JSON.stringify(query);
  if (invoiceResults?.key === key) return invoiceResults;
  const request = { key, accepted: S.state?.counts?.invoices };
  invoiceResults = request;
  api("POST", "/api/invoices", query).then((data) => { request.data = data; }).catch((error) => {
    request.error = error.message;
  }).finally(() => {
    const [page] = parts();
    if (invoiceResults === request && (page === "" || page === "invoices")) renderWithSearchFocus();
  });
  return request;
}

// Looks again while the texts of some PDFs are still being read.
async function refreshSearch() {
  const request = invoiceResults;
  const query = invoiceQuery();
  if (request.key !== currentOrg + "\n" + JSON.stringify(query)) return;
  const data = await api("POST", "/api/invoices", query);
  const [page] = parts();
  if (page && page !== "invoices") return;
  const busy = S.ui.selected || document.activeElement?.tagName === "SELECT" || $(".modal-back") || $(".menu");
  if (invoiceResults !== request || busy || JSON.stringify(data) === JSON.stringify(request.data)) return;
  request.data = data;
  renderWithSearchFocus(renderInPlace);
}

function invoicesView() {
  const u = S.ui;
  const request = invoicePage();
  const {docs: list = [], periods = [], total = 0, limit = 100, offset = 0} = request.data || {};
  const checkedIds = [...u.checked];
  const session = u.group === "session";
  const groupKey = (d) => session ? d.created_at.slice(0, 10) : periodKey(d);
  const groups = new Map();
  for (const doc of list) {
    const group = groupKey(doc);
    if (!groups.has(group)) groups.set(group, []);
    groups.get(group).push(doc.id);
  }
  const selectMatching = async (checked, group) => {
    const query = { ...invoiceQuery(), ids_only: true };
    const key = invoiceResults?.key;
    if (group !== undefined) query.group = group;
    try {
      const ids = await api("POST", "/api/invoices", query);
      if (invoiceResults?.key !== key) return;
      for (const id of ids) checked ? u.checked.add(id) : u.checked.delete(id);
      render();
    } catch (error) { fail(error); }
  };

  const fileInput = h("input", { type: "file", accept: "application/pdf,.pdf,text/xml,application/xml,.xml", multiple: true, style: "display:none", onchange: async () => {
    if (!fileInput.files.length) return;
    const fd = new FormData();
    for (const f of fileInput.files) fd.append("file", f, f.name);
    try { const r = await api("POST", "/api/documents/upload", fd); toast(uploadSummary(r), Boolean(r.failed?.length || r.unreadable?.length || r.incomplete)); await reload("docs", "state"); render(); } catch (e) { fail(e); }
  } });

  const search = inp(u.search, { placeholder: tr("Search invoices"), "aria-label": tr("Search invoices"), title: tr("Search vendor, number, file name, note, email subject, amount and the text of the PDF"), oninput: (e) => {
    clearTimeout(window.__st);
    const value = e.target.value;
    window.__st = setTimeout(() => setFilters({ search: value }, { replace: true }), 250);
  } });
  const allBox = h("input", { type: "checkbox", title: tr("Select all matching invoices"), disabled: !total, checked: total > 0 && checkedIds.length === total, onchange: (e) => selectMatching(e.target.checked) });
  allBox.indeterminate = checkedIds.length > 0 && checkedIds.length < total;
  allBox.setAttribute("aria-label", tr("Select all matching invoices"));

  const filters = tagFilterState();
  const tagFiltered = filters.tags.length || filters.group || filters.untagged || filters.scope;
  if (request.data) {
    const ids = list.map((d) => d.id);
    // The open invoice left the same filtered list on refresh, for example after it got the
    // missing tag: open the next one.
    if (tagFiltered && u.selected && !ids.includes(u.selected) && shownInvoices.key === request.key) {
      const at = shownInvoices.ids.indexOf(u.selected);
      if (at >= 0) u.selected = shownInvoices.ids.slice(at + 1).find((id) => ids.includes(id)) || ids[0] || null;
    }
    shownInvoices = { key: request.key, ids };
  }

  const body = h("div", { class: "col-body" });
  if (filters.scope) body.append(exportScopeNotice(filters.scope, request.data ? total : null));
  if (u.dropped) body.append(h("div", { class: "notice", style: "margin:10px 14px" }, u.dropped, " ",
    h("a", { href: "#", onclick: (e) => { e.preventDefault(); u.dropped = null; render(); } }, tr("Dismiss"))));
  if (S.state.counts.inbox) body.append(h("div", { class: "notice", style: "margin:10px 14px" }, h("b", {}, tr("Review incoming invoices. ")), trParts`Review incoming documents before they appear in All Invoices. ${h("a", { href: "#/inbox" }, tr("Go to Inbox"))}`));
  if (request.error) {
    body.append(h("div", { class: "empty" }, request.error, " ",
      h("button", { class: "btn sm", onclick: () => { invoiceResults = null; render(); } }, tr("Retry"))));
  } else if (!request.data) {
    body.append(h("div", { class: "empty" }, tr("Loading invoices…")));
  } else if (!total) {
    body.append(h("div", { class: "empty" }, S.state.counts.invoices ? tr("No matching invoices.") :
      [h("h3", {}, tr("No invoices found.")), h("div", {}, tr("Add an integration and press Collect all, or import PDFs."))]));
  }
  const searched = request.data?.pdf_search;
  const gaps = searchGaps(searched);
  if (gaps) body.append(h("div", { class: "muted small", style: "margin:10px 14px" }, gaps));
  let lastGroup = null;
  for (const d of list) {
    const group = groupKey(d);
    if (group !== lastGroup) {
      lastGroup = group;
      const label = session ? tr("Added on") + " " + new Date(group).toLocaleDateString(locale, {
        weekday: "short", year: "numeric", month: "numeric", day: "numeric", timeZone: "UTC",
      }) : periodLabel(group);
      const ids = groups.get(group);
      body.append(h("div", { class: "group-row" }, h("input", {
        type: "checkbox", checked: ids.every((id) => u.checked.has(id)),
        indeterminate: ids.some((id) => u.checked.has(id)) && !ids.every((id) => u.checked.has(id)),
        "aria-label": tr`Select invoices ${label}`,
        onchange: (e) => selectMatching(e.target.checked, group),
      }), label));
    }
    const exp = Object.values(d.exports || {});
    const expMark = exp.some((e) => e.status === "failed") ? h("span", { class: "badge red", title: exp.map((e) => serverText(e.error)).filter(Boolean).join("\n") }, "!") : null;
    const tagMark = missingTagsBadge(d);
    body.append(h("div", { class: "inv-row" + (u.selected === d.id ? " on" : ""), onclick: (e) => { if (e.target.type === "checkbox") return; u.selected = d.id; render(); } },
      h("input", { type: "checkbox", checked: u.checked.has(d.id), "aria-label": tr`Select ${d.vendor || tr("Unknown Vendor")} invoice ${d.invoice_id || d.metadata?.file_name || d.id}`, onchange: (e) => { e.target.checked ? u.checked.add(d.id) : u.checked.delete(d.id); render(); } }),
      h("div", { class: "l" }, h("div", { class: "v" }, invoiceAvatar(d), d.vendor || tr("Unknown Vendor"), expMark, tagMark, d.provider === "test" ? h("span", { class: "badge", title: tr("This invoice comes from the Test invoices integration") }, tr("Test")) : null), h("div", { class: "sub" }, d.invoice_id || d.metadata?.file_name || tr("Unknown ID"), tagNames(d)), searchExcerpt(searched?.excerpts?.[d.id])),
      h("div", { class: "r" }, h("div", { class: "amt" }, money(d)), h("div", { class: "sub" }, fmtDate(d.date)))));
  }
  const sourceNames = [
    ...S.integrations.filter((i) => u.integration.split(",").includes(i.id)).map((i) => i.name),
    ...S.vendors.filter((v) => u.vendor.split(",").includes(v.id)).map((v) => v.name),
  ];
  const filterLabel = sourceNames.length > 1 ? tr`${sourceNames.length} sources` : sourceNames[0];
  const listCol = h("section", { class: "col" },
    h("div", { class: "col-head" }, tr("Invoices"), filterLabel ? h("span", { class: "pill" }, filterLabel, " ", h("a", { href: "#", title: tr("Clear source filters"), "aria-label": tr("Clear source filters"), onclick: (e) => { e.preventDefault(); setFilters({ vendor: "", integration: "" }); } }, "×")) : null, h("span", { class: "spacer" }),
      fileInput, only("editor", h("button", { class: "icon-btn", title: tr("Import PDF"), onclick: () => fileInput.click() }, icon("upload", "ico"))),
      only("editor", h("button", { class: "btn sm primary", disabled: S.state.running, onclick: () => startRun("smart") }, S.state.running ? tr("Collecting…") : tr("Collect all")))),
    tagFilterTools(),
    h("div", { class: "col-tools" }, allBox,
      h("label", { class: "invoice-search" }, h("span", { class: "ico", "aria-hidden": "true" }, icon("search")), search),
      sel(u.period, [["all", tr("All")], ...periods.map((p) => [p, periodLabel(p)])], { title: tr("Period"), disabled: !request.data, onchange: (e) => setFilters({ period: e.target.value }) }),
      sel(u.group, [["session", tr("By Session")], ["date", tr("By Date")]], { title: tr("View Mode"), onchange: (e) => setFilters({ group: e.target.value }) }),
      u.autoAccepted || S.vendors.some((v) => v.acceptance === "auto_accepted") ? sel(u.autoAccepted ? "auto" : "", [["", tr("Accepted by anyone")], ["auto", tr("Accepted automatically")]],
        { title: tr("How it was accepted"), onchange: (e) => setFilters({ autoAccepted: e.target.value === "auto" }) }) : null),
    checkedIds.length ? h("div", { class: "col-tools", style: "background:var(--muted)" }, h("b", { class: "small" }, tr`${checkedIds.length} selected`), h("span", { class: "spacer" }),
      h("button", { class: "btn sm", onclick: () => downloadInvoices(checkedIds).catch(fail) }, tr("ZIP")),
      only("editor", h("button", { class: "btn sm", onclick: () => bulkTagDialog(checkedIds) }, icon("tag"), tr("Tags"))),
      only("editor", h("button", { class: "btn sm", onclick: () => exportDialog(checkedIds) }, tr("Export"))),
      S.state.erpConnection && can("editor") ? h("button", { class: "btn sm", onclick: () => erpPreview(checkedIds).catch(fail) }, tr("ERP preview")) : null,
      only("editor", h("button", { class: "btn sm danger", onclick: async () => { await api("POST", "/api/documents/delete", { ids: checkedIds }); u.checked.clear(); toast(tr("Moved to Recently Deleted")); await reload("docs", "state"); render(); } }, tr("Delete")))) : null,
    total > limit ? h("div", { class: "col-tools" },
      h("button", { class: "btn sm", disabled: offset === 0, onclick: () => { u.invoiceOffset = offset - limit; render(); } }, tr("Previous")),
      h("span", { class: "small muted" }, tr`${offset + 1}–${offset + list.length} of ${total}`),
      h("button", { class: "btn sm", disabled: offset + limit >= total, onclick: () => { u.invoiceOffset = offset + limit; render(); } }, tr("Next"))) : null,
    body);
  return h("div", { class: "shell three" }, mainSidebar(), listCol, invoicePane(list.find((d) => d.id === u.selected)));
}

// Why an invoice is in the search results when only its PDF matches.
function searchExcerpt(excerpt) {
  if (!excerpt) return null;
  return h("div", { class: "excerpt" }, `${tr("In the PDF")}: `, excerpt.before, h("mark", {}, excerpt.found), excerpt.after);
}

// What a search did not look at. Null if it saw everything.
function searchGaps(searched) {
  if (!searched) return null;
  if (searched.fields_only) return tr("Enter at least 3 letters or digits to search inside the PDFs too.");
  const { waiting, unread } = searched;
  return [
    waiting ? trn(waiting, "1 more invoice has a PDF that is not read yet.", "{0} more invoices have PDFs that are not read yet.", waiting) : null,
    unread ? trn(unread, "1 more invoice has a PDF that could not be read completely.", "{0} more invoices have PDFs that could not be read completely.", unread) : null,
    waiting || unread ? tr("Search finds them only by details such as vendor, number or amount.") : null,
  ].filter(Boolean).join(" ") || null;
}

// Filter the list by tags, by a group the invoices have no tag from, or to untagged invoices.
function tagFilterTools() {
  const u = S.ui;
  const { tags: active } = tagFilterState();
  if (!S.tags.tags.length && !S.tags.groups.length) return null;
  const groupName = (t) => S.tags.groups.find((g) => g.id === t.group_id)?.name;
  const label = (t) => (t.group_id ? `${groupName(t)}: ${t.name}` : t.name);
  const addable = S.tags.tags.filter((t) => !active.includes(t.id));
  const add = sel("", [["", tr("Has tag…")], ...addable.map((t) => [t.id, label(t)])], {
    title: tr("Show invoices with this tag"), "aria-label": tr("Filter by tag"),
    onchange: (e) => { if (e.target.value) setFilters({ tagFilter: [...active, e.target.value] }); },
  });
  const missing = sel(u.missing, [["", tr("Missing tag in…")], ...S.tags.groups.map((g) => ["group:" + g.id, tr`No ${g.name}`]), ["untagged", tr("No tags at all")]], {
    title: tr("Show invoices without a tag from a group"), "aria-label": tr("Filter by missing tag"),
    onchange: (e) => setFilters({ missing: e.target.value }),
  });
  const pills = active.map((id) => h("span", { class: "pill" }, label(tagById(id)), " ",
    h("a", { href: "#", title: tr("Remove filter"), onclick: (e) => { e.preventDefault(); setFilters({ tagFilter: active.filter((x) => x !== id) }); } }, "×")));
  const mode = active.length > 1 ? sel(u.tagMode, [["all", tr("Match all")], ["any", tr("Match any")]], {
    title: tr("How the selected tags combine"), "aria-label": tr("Tag match mode"),
    onchange: (e) => setFilters({ tagMode: e.target.value }),
  }) : null;
  return h("div", { class: "col-tools", style: "flex-wrap:wrap" }, icon("tag"), add, mode, pills, h("span", { class: "spacer" }), missing);
}

// The invoices an export check reported, and the groups they miss: choosing a group narrows
// the list to the invoices still missing it.
function exportScopeNotice(scope, shown) {
  const u = S.ui;
  const n = scope.ids.length;
  const count = shown === null || shown === n ? invoicesText(n) : tr`${shown} of ${n} invoices`;
  const groups = scope.groups.filter((g) => S.tags.groups.some((x) => x.id === g.id));
  return h("div", { class: "notice", style: "margin:10px 14px" },
    h("b", {}, tr`Export check: ${count} shown. `),
    groups.length ? [tr("Missing: "), groups.map((g, i) => [i ? ", " : "",
      h("a", { href: "#", title: tr`Show the invoices without ${g.name}`, style: u.missing === "group:" + g.id ? "font-weight:600" : "",
        onclick: (e) => { e.preventDefault(); setFilters({ missing: "group:" + g.id }); } }, g.name)]), ". "] : null,
    h("a", { href: "#", onclick: (e) => { e.preventDefault(); u.scope = null; setFilters({ tagFilter: [], tagMode: "all", missing: "" }); } }, tr("Show all invoices")));
}

// What tagging rules can read of an invoice's PDF. Loaded separately: the text is not part of the list.
function pdfTextLine(d) {
  const line = h("div", { class: "muted small", style: "margin:-6px 0 10px" });
  api("GET", `/api/documents/${d.id}/text`).then((t) => { line.textContent = pdfTextLabel(t); }).catch(() => {});
  return line;
}

function pdfTextLabel(t) {
  const pages = trn(t.pages, "1 page", "{0} pages", t.pages);
  const ocr = t.ocr_pages ? tr`, ${t.ocr_pages} with OCR` : "";
  const why = t.error ? ` (${serverText(t.error)})` : "";
  switch (t.status) {
    case "pending": return tr("PDF text: waiting to be read");
    case "extracted": return tr`PDF text: read (${pages}${ocr})`;
    case "empty": return tr`PDF text: none found (${pages})`;
    case "partial": return tr`PDF text: ${t.unread_pages} of ${pages} not read${why}`;
    case "unavailable": return tr`PDF text: not read${why}`;
    default: return tr`PDF text: could not be read${why}`;
  }
}

function fieldSource(d, selected, label, org, title = tr("Invoice source")) {
  if (!selected) return ""; // replaceChildren(null) would print "null"
  const name = { manual: tr("Manual"), ocr: "OCR", qr: "QR", e_invoice: tr("E-invoice"), vendor: tr("Vendor default"), remembered: tr("Learned") }[selected.kind];
  const evidence = placeOfSource(selected);
  return h("span", { class: "invoice-source field-source", "aria-label": tr`Source for ${label}` },
    name ? h("span", { class: "badge", "data-field-source": selected.kind,
      ...(selected.kind === "remembered" ? { title: tr("In the same place as on an earlier invoice of this vendor") } : {}) }, name) : null,
    evidence ? h("button", { type: "button", class: "btn sm",
      "aria-label": tr`Source for ${label}, page ${evidence.page}`,
      "data-reads": true, onclick: () => paymentSource(d, evidence, org, selected.payload ?? null, title) }, tr`Page ${evidence.page}`) : null);
}

/** Where a value is printed. Invoice data is in a file and not at a place on a page. */
const placeOfSource = (source) => !source || source.kind === "e_invoice" ? null : source.evidence || (source.page ? { page: source.page } : null);

function invoiceCandidateSource(candidate) {
  if (candidate.vendor) return { kind: "vendor" };
  return { kind: candidate.remembered ? "remembered" : candidate.e_invoice ? "e_invoice" : candidate.ocr ? "ocr" : "pdf_text", evidence: candidate.evidence };
}

const candidateOrigin = (candidate) => candidate.remembered ? tr("remembered") : candidate.e_invoice ? tr("e-invoice") : candidate.ocr ? "OCR" : tr("printed");

/** The place on the page. Invoice data has none. */
const candidatePlace = (candidate) => candidate.e_invoice ? {} : { evidence: candidate.evidence };

/** What to know about the invoice data of a document before its values are used. */
function eInvoiceNote(read) {
  if (!read) return null;
  if (read.error) return h("p", { class: "notice" }, tr`The e-invoice data of this document can't be read: ${serverText(read.error)}`);
  if (read.matches === false) return h("p", { class: "notice" }, tr("The e-invoice data has a number or a total that the PDF does not show. Check which one is right."));
  return h("p", { class: "muted small" }, tr`This document has e-invoice data (${read.format}). Its values are suggested first.`);
}

/** Asks about a document that looks like a credit note, and says if that was not checked. */
function typeCheckNote(d, beforeAnswer) {
  const check = d.type_check;
  if ((d.type || d.doc_type) !== "invoice") return null;
  if (check?.state === "unread") return h("p", { class: "muted small" }, tr("BillCraft could not read every page, so it did not check whether this is a credit note."));
  if (check?.state !== "asked") return null;
  const why = { heading: (sign) => tr`The document says “${sign.text}”.`, negative_total: (sign) => tr`The total is negative: “${sign.text}”.`, e_invoice: () => tr("The e-invoice data says that it is a credit note.") };
  const answer = async (type) => {
    let done, saved;
    try {
      // Answering loads the document again. Until then, the form must not save the old type.
      done = beforeAnswer(type);
      await api("POST", `/api/documents/${d.id}/type`, { type });
      saved = type;
      toast(type === "refund" ? tr("Saved as a credit note") : tr("It stays an invoice"));
      await reload("docs", "state");
      render();
    } catch (error) { fail(error); }
    finally { done?.(saved); }
  };
  return h("div", { class: "notice", role: "group", "aria-label": tr("Invoice or credit note?") },
    h("b", {}, tr("Invoice or credit note?")),
    h("ul", {}, check.signs.map((sign) => h("li", {}, why[sign.kind](sign), " ",
      sign.page ? h("button", { "data-reads": true, type: "button", class: "btn sm", onclick: () => paymentSource(d, { page: sign.page, quote: sign.text }, currentOrg, null, tr("Invoice source")) }, tr`Page ${sign.page}`) : null))),
    h("p", { class: "small" }, tr("It is not exported or sent to the ERP until you answer. A “Gutschrift” that the customer wrote to pay the supplier is an invoice.")),
    h("div", { class: "row" },
      h("button", { type: "button", class: "btn sm", onclick: () => answer("refund") }, tr("Credit note")),
      h("button", { type: "button", class: "btn sm", onclick: () => answer("invoice") }, tr("Invoice"))));
}

/** The same as a box for the open invoice. */
const priceNotice = (d) => {
  const note = priceNote(d);
  return note && h("div", { class: "notice", role: "group", "aria-label": tr("Higher than usual") }, h("b", {}, tr("Higher than usual")), h("p", { class: "small" }, note));
};

/** Shows a document beside the ones that seem to be the same invoice, and saves what a person decides. */
function sameInvoiceNote(d, beforeAnswer) {
  if (d.deleted_at || !sameInvoiceIds(d).length) return null;
  const box = h("div", { class: "notice same-invoice", role: "group", "aria-label": tr("Is this the same invoice?") },
    h("b", {}, tr("Is this the same invoice?")), h("p", { class: "small" }, tr("Loading the other document…")));
  const org = currentOrg;
  const rows = [
    [tr("Source"), (x) => [S.integrations.find((i) => i.id === x.integration_id)?.name || providerLabel(x), fmtTime(x.created_at)].join(" · "), false],
    [tr("File"), (x) => x.file, false],
    [tr("Vendor"), (x) => x.vendor, true], [tr("Invoice number"), (x) => x.number, true], [tr("Invoice date"), (x) => x.date && fmtDate(x.date), true],
    [tr("Total"), (x) => x.total == null ? "" : money({ amount: x.total, currency: x.currency }), true], [tr("Type"), (x) => TYPE_LABELS[x.type] || x.type, true],
  ];
  const paint = ({ document: mine, others }) => {
    const answer = async (other, choice, message) => {
      let done;
      try {
        done = beforeAnswer();
        await api("POST", `/api/documents/${d.id}/same-invoice`, { other: other.id, answer: choice });
        toast(message);
        await reload("docs", "state");
        render();
      } catch (error) { fail(error); }
      finally { done?.(); }
    };
    const sent = (x, text) => x.sent.length ? h("p", { class: "small" }, trParts`${h("b", {}, text(x.sent.join(", ")))} Deleting it here does not remove it there.`) : null;
    const compare = (other) => {
      const shown = rows.map(([label, value, compared]) => [label, value(mine) || "", value(other) || "", compared]).filter(([, a, b]) => a || b);
      const differs = shown.filter(([, a, b, compared]) => compared && a !== b);
      return h("div", { class: "same-invoice-pair" },
        h("table", {}, h("thead", {}, h("tr", {}, h("td", {}), h("th", { scope: "col" }, tr("This document")), h("th", { scope: "col" }, tr("Other document")))),
          h("tbody", {}, shown.map((row) => h("tr", { class: differs.includes(row) ? "differs" : "" },
            h("th", { scope: "row" }, row[0]), h("td", {}, row[1] || tr("Unknown")), h("td", {}, row[2] || tr("Unknown")))))),
        h("p", { class: "small" }, differs.length ? tr`Different: ${differs.map(([label]) => midSentence(label)).join(", ")}.` : tr("All these values are the same.")),
        sent(mine, (to) => tr`This document was already sent to ${to}.`), sent(other, (to) => tr`The other document was already sent to ${to}.`),
        h("div", { class: "row" },
          h("button", { "data-reads": true, type: "button", class: "btn sm", onclick: () => modal(tr("Compare the documents"), h("div", { class: "same-invoice-pdfs" },
            [[mine, tr("This document")], [other, tr("Other document")]].map(([x, name]) => h("section", {}, h("b", {}, name),
              h("iframe", { src: `/api/documents/${x.id}/pdf#toolbar=0&view=FitH`, title: name })))), [], true) }, tr("Show both PDFs")),
          can("editor") ? [
            h("button", { type: "button", class: "btn sm", onclick: () => answer(other, "keep_this", tr("The other document is in the trash")) }, tr("Keep only this one")),
            h("button", { type: "button", class: "btn sm", onclick: () => answer(other, "keep_other", tr("This document is in the trash")) }, tr("Keep only the other one")),
            h("button", { type: "button", class: "btn sm", onclick: () => answer(other, "different", tr("Saved as two invoices")) }, tr("They are different invoices"))] : null));
    };
    box.replaceChildren(h("b", {}, tr("Is this the same invoice?")),
      h("p", { class: "small" }, d.same_invoice?.with?.length
        ? tr("This document is not accepted automatically, exported or sent to the ERP until you answer. A document that you don't keep goes to the trash.")
        : tr("The other document waits for your answer. A document that you don't keep goes to the trash.")),
      ...others.map(compare));
  };
  api("GET", `/api/documents/${d.id}/same-invoice`).then((found) => {
    if (currentOrg !== org) return;
    if (found.others.length) paint(found);
    else box.remove();
  }).catch((error) => box.replaceChildren(h("b", {}, tr("Is this the same invoice?")), h("p", { class: "small" }, tr`The other document could not be loaded: ${error.message}`)));
  return box;
}

function invoiceSourcePatch(source) {
  if (["manual", "vendor"].includes(source?.kind)) return { kind: source.kind };
  if (["ocr", "pdf_text", "e_invoice", "remembered"].includes(source?.kind)) {
    return { kind: source.kind, page: source.evidence?.page ?? source.page };
  }
  return null;
}

/** Which of several equal values a person clicked, so that BillCraft can find the same place on the next invoice. */
const invoicePicks = (sources) => Object.fromEntries(Object.entries(sources)
  .filter(([, source]) => source?.kind === "manual" && source.evidence?.pick).map(([name, source]) => [name, source.evidence.pick]));

// ---------- Inbox review ----------
/** The same number can be written with other zeros. */
const decimalKey = (value) => /^-?\d+(\.\d+)?$/.test(value)
  ? value.replace(/^(-?)0+(?=\d)/, "$1").replace(/(\.\d*?)0+$/, "$1").replace(/\.$/, "") : value;
/** How an invoice gets paid, as the server names it. */
const PAYMENT_METHODS = { transfer: tr("Transfer"), direct_debit: tr("Direct debit"), paid: tr("Already paid") };
const AMOUNTS = ["amount", "subtotal", "outstanding_balance"];
/** Zeros at the start mean nothing in an amount, but they are part of a number such as 00123. */
function sameValue(name, a, b) {
  const [left, right] = [a, b].map((value) => String(value ?? "").trim());
  return left === right || (AMOUNTS.includes(name) && decimalKey(left) === decimalKey(right));
}

/** A saved source has no more than a page. While the value is the one in the document, its place is known. */
function knownSource(name, source, candidate, value) {
  if (!candidate || source?.kind === "manual" || source?.evidence || !sameValue(name, candidate.value, value)) return source;
  return !source || source.page === candidate.evidence?.page ? { ...invoiceCandidateSource(candidate), ...(source?.kind ? { kind: source.kind } : {}) } : source;
}

/** What the document says, if the field has something else. */
function suggestionHint(d, name, candidate, current, label, org, use) {
  if (!candidate || sameValue(name, candidate.value, current)) return "";
  const evidence = candidate.e_invoice ? null : candidate.evidence;
  const value = name === "payment_method" ? PAYMENT_METHODS[candidate.value] : candidate.value;
  return h("div", { class: "suggestion" },
    evidence ? h("button", { type: "button", class: "source-link", "aria-label": tr`Source for ${label}, page ${evidence.page}`,
      "data-reads": true, onclick: () => paymentSource(d, evidence, org, null, tr("Invoice source")) }, tr`Page ${evidence.page}`) : tr("The e-invoice"),
    candidate.remembered ? tr(" shows, where earlier invoices of this vendor have it, ") : candidate.ocr ? tr(" shows (OCR) ") : tr(" shows "), h("b", {}, value), ". ",
    h("button", { type: "button", class: "source-link", "aria-label": tr`Use ${candidateOrigin(candidate)} value ${value} for ${label}`, onclick: use }, tr("Use it")));
}

// Which parts are open, also after the page is drawn again.
const openReviewParts = new Set();
function reviewPart(key, attrs, title, ...content) {
  const part = h("details", { ...attrs, open: openReviewParts.has(key) }, title, ...content);
  part.addEventListener("toggle", () => { if (part.open) openReviewParts.add(key); else openReviewParts.delete(key); });
  return part;
}

/** A closed section of the review that says what is in it. */
function reviewFold(d, title, ...content) {
  const text = h("span", { class: "fold-summary" });
  const element = reviewPart(`${currentOrg}:${d.id}:${title}`, { class: "review-fold" },
    h("summary", {}, h("span", { class: "fold-title" }, title), text), h("div", { class: "fold-body" }, ...content));
  return { element, summary: (value, check) => { text.replaceChildren(check ? h("span", { class: "fold-check" }, check) : value || tr("Empty")); } };
}

const PICK_KINDS = { date: tr("a date"), amount: tr("an amount"), iban: tr("an IBAN"), bic: tr("a BIC"), email: tr("an email address"),
  phone: tr("a phone number"), website: tr("a website") };
// A name in capitals can look like a BIC, and most numbers can be a phone number.
const SURE_KINDS = ["date", "amount", "iban", "email", "website"];
const pickFits = (target, box) => target.kind === "text" || Boolean(box.values[target.kind] && !(target.positive && box.values[target.kind].startsWith("-")));
const pickValue = (target, box) => box.values[target.kind] ?? box.text;

/** The box that a field has its value from. The same value can be printed several times. */
function boxOfField(target, page, boxes) {
  const value = target.value().trim();
  const evidence = target.evidence();
  // What a person typed or saved has no place. It can still be on the page.
  if (!value || (evidence && evidence.page !== page)) return null;
  const compact = (text) => text.replace(/\s/g, "").toLowerCase();
  const equal = boxes.filter((box) => pickFits(target, box) && (target.kind === "amount"
    ? decimalKey(pickValue(target, box)) === decimalKey(value) : compact(pickValue(target, box)) === compact(value)));
  const [left, top, right, bottom] = evidence?.region || [0, 0, 0, 0];
  const inside = ({ region }) => {
    const [x, y] = [(region[0] + region[2]) / 2, (region[1] + region[3]) / 2];
    return left <= x && x <= right && top <= y && y <= bottom;
  };
  return (evidence?.region && equal.find(inside)) || equal.find((box) => evidence?.quote?.includes(box.text)) || equal[0] || null;
}

/** Which of the equal values on a page this box is, in the order of reading. */
function pickOfBox(target, box, page, boxes) {
  const value = decimalKey(pickValue(target, box));
  const equal = boxes.filter((other) => pickFits(target, other) && decimalKey(pickValue(target, other)) === value);
  const middle = ({ region }) => (region[1] + region[3]) / 2;
  const sameLine = (a, b) => Math.abs(middle(a) - middle(b)) < (a.region[3] - a.region[1]) / 2;
  equal.sort((a, b) => sameLine(a, b) ? a.region[0] - b.region[0] : middle(a) - middle(b));
  return { page, nth: equal.indexOf(box), of: equal.length };
}

/** The fields that a value of the document can go to, and the last pick to undo. */
function valuePicker() {
  const targets = new Map();
  let undoes = null;
  const picker = {
    targets, active: null, undo: null, view: null,
    /** A target has a label, a kind, its input, evidence(), mark(evidence), snapshot() and restore(snapshot). */
    add(name, target) {
      const known = targets.get(name);
      if (known?.input !== target.input) {
        target.input.addEventListener("focus", () => picker.activate(name));
        // A field that already has the focus can take another value.
        target.input.addEventListener("click", () => picker.activate(name));
        // Undo would lose what was typed after the pick.
        target.input.addEventListener("input", () => { if (undoes === name) picker.saved(); });
        target.input.addEventListener("blur", (event) => { if (!picker.view?.contains(event.relatedTarget)) picker.activate(null); });
      }
      targets.set(name, { ...target, value: target.value ?? (() => String(target.input.value ?? "")) });
    },
    // Fields that a template or the type of the document hides are no targets.
    open: () => [...targets].filter(([, { input }]) => !input.disabled && input.isConnected && !input.closest("[hidden]")),
    activate(name) {
      if (picker.active === name) return;
      picker.active = name;
      picker.view?.draw(name ? null : undefined);
    },
    use(name, box, page, boxes = [box]) {
      const target = targets.get(name);
      if (!target?.input.isConnected) return;
      if (target.input.disabled) return picker.view.draw(tr("BillCraft is still saving. Try again in a moment."));
      if (!pickFits(target, box)) return picker.view.draw(tr`“${box.text}” is not ${target.positive && box.values.amount ? tr("an amount to transfer") : PICK_KINDS[target.kind]}, so ${target.label} did not change.`);
      const before = target.snapshot();
      undoes = null;
      const value = pickValue(target, box);
      target.input.value = value;
      // The same as typing it, so that a later suggestion never replaces it.
      target.input.dispatchEvent(new Event("input", { bubbles: true }));
      target.mark({ page, quote: box.text, region: box.region, pick: pickOfBox(target, box, page, boxes) });
      picker.active = null;
      undoes = name;
      picker.undo = () => { 
        picker.undo = undoes = null;
        // The payment details can be drawn again in the meantime.
        targets.get(name).restore(before);
        picker.view.draw(tr`${target.label} is back to what it was.`);
      };
      picker.view.draw(tr`${target.label} is now ${value}.${name.startsWith("pay_") ? tr(" Check the payment details, then save.") : ""}`, box);
    },
    // What was saved can't be undone here.
    saved() { picker.undo = undoes = null; picker.view?.draw(); },
    changed() { picker.view?.paint(); },
    ready() { picker.view?.retry(); },
  };
  return picker;
}

/** Fetches the pages one after another, because the server draws only a few at a time. */
async function fetchPage(path, org, live, signal) {
  for (let attempt = 0; ; attempt += 1) {
    const response = await fetch(instancePath(path), { credentials: "same-origin", headers: { "X-Org": org }, signal });
    if (response.ok || !live()) return response;
    if (response.status !== 429 || attempt === 5) throw Object.assign(new Error(tr("Page unavailable")), { status: response.status });
    await new Promise((resolve) => setTimeout(resolve, 700 * (attempt + 1)));
  }
}

/** The pages of the document with a box around each value, to fill the fields from. Or the PDF itself. */
function reviewViewer(d, picker) {
  const org = currentOrg;
  const frame = h("iframe", { title: tr("Invoice viewer"), hidden: true });
  const source = h("div", { class: "viewer-source", hidden: true });
  const status = h("div", { class: "viewer-status", role: "status" });
  const undo = h("button", { type: "button", class: "btn sm", hidden: true, onclick: () => picker.undo?.() }, tr("Undo"));
  const cancel = h("button", { type: "button", class: "btn sm", hidden: true, onmousedown: (event) => event.preventDefault(),
    onclick: () => { document.activeElement?.blur?.(); picker.activate(null); } }, tr("Cancel"));
  const toggle = h("button", { type: "button", class: "btn sm", onclick: () => (mode === "pages" ? show("pdf") : load()) }, tr("Show PDF"));
  const list = h("div", { class: "viewer-pages" });
  const scroll = h("div", { class: "viewer-scroll" }, list);
  const element = h("section", { class: "review-viewer", "aria-label": tr("Document") },
    h("div", { class: "viewer-tools" }, status, undo, cancel, toggle), scroll, source, frame);
  const live = () => element.isConnected;
  const pages = new Map();
  let mode = "pages";
  let message = null;
  let marked = null;
  let started = false;
  // The text of a new PDF is read after it arrives.
  let waiting = false;
  // A place that a person asked for before the pages were there.
  let wanted = null;
  const leaving = new AbortController();
  const fetchHere = (path) => fetchPage(path, org, live, leaving.signal);

  const show = (next, why) => {
    mode = next;
    scroll.hidden = next !== "pages";
    frame.hidden = next !== "pdf";
    source.hidden = true;
    if (next === "pdf" && !frame.getAttribute("src")) frame.setAttribute("src", instancePath(`/api/documents/${d.id}/pdf#toolbar=0&view=FitH`));
    toggle.textContent = next === "pages" ? tr("Show PDF") : can("editor") ? tr("Pick values") : tr("Show pages");
    draw(why ?? undefined);
  };
  /** `text` says what happened. Without it, the line says what a person can do. */
  const draw = (text, box) => {
    message = text ?? null;
    if (box !== undefined) marked = box;
    const target = picker.targets.get(picker.active);
    if (target && text === null) {
      const page = pages.get(target.evidence()?.page);
      marked = page?.boxes ? boxOfField(target, page.number, page.boxes) : null;
    }
    const unread = [...pages.values()].find((page) => page.problem)?.problem;
    status.textContent = message ?? (mode !== "pages" || !can("editor") ? "" : target ? tr`Click the value for ${target.label} on the page.`
      : unread ?? (matchMedia("(hover: hover)").matches ? tr("Click a value on the page, or drag it onto a field.") : tr("Tap a value on the page to use it.")));
    undo.hidden = !picker.undo;
    cancel.hidden = !(target && mode === "pages");
    paint();
  };
  const paint = () => {
    const target = picker.targets.get(picker.active);
    element.classList.toggle("choosing", Boolean(target));
    const open = picker.open().map(([, field]) => field);
    for (const page of pages.values()) {
      if (!page.boxes) continue;
      const used = new Map();
      for (const field of open) {
        const box = boxOfField(field, page.number, page.boxes);
        if (box) used.set(box, [...(used.get(box) || []), field.label]);
      }
      for (const [box, button] of page.buttons) {
        const labels = used.get(box);
        const fits = target && target.kind !== "text" && pickFits(target, box);
        button.className = `value-box${labels ? " used" : Object.keys(box.values).length ? "" : " plain"}${fits ? " fits" : ""}${box === marked ? " marked" : ""}`;
        button.title = labels ? tr`Used for ${labels.join(", ")}` : tr("Not used yet");
        button.setAttribute("aria-label", `${box.text}, ${labels ? tr`used for ${labels.join(", ")}` : tr("not used yet")}`);
      }
    }
  };
  const menu = (button, box, page, boxes) => {
    // The most likely fields first: codes are numbers, other text is a name or an address.
    const code = /\d{3}/.test(box.text) && !/\s/.test(box.text);
    const codes = ["invoice_id", "pay_reference", "po_number", "vendor_vat_id", "vendor_tax_id", "credited_invoice"];
    const typed = SURE_KINDS.some((kind) => box.values[kind]);
    const options = picker.open().filter(([, target]) => (typed ? target.kind !== "text" : true) && pickFits(target, box));
    const rank = ([name, target]) => (!typed && target.kind === "text" && codes.includes(name) !== code ? 2 : 0) + (target.value().trim() ? 1 : 0);
    options.sort((a, b) => rank(a) - rank(b));
    if (!options.length) return draw(tr("No field on this invoice takes this value."));
    const close = popup(button, [h("div", { class: "mh" }, tr("Use this value as")), options.map(([name, target]) =>
      h("button", { type: "button", class: "mi", onclick: () => { close(); button.focus(); picker.use(name, box, page, boxes); } },
        h("span", {}, target.label), h("span", { class: "pick-now" }, target.value().trim() || tr("Empty"))))]);
  };

  /** Follows the mouse until the value is dropped on a field. A finger scrolls the page instead and can tap a value. */
  let dragged = false;
  const drag = (start, box, page, boxes) => {
    dragged = false;
    if (start.button !== 0 || start.pointerType === "touch") return;
    const form = element.parentElement?.querySelector(".review-form");
    const area = form?.querySelector(".review-scroll");
    let ghost = null;
    let over = null;
    let fold = null;
    let timer;
    let scrolling;
    let step = 0;
    const holder = (name) => [...form.querySelectorAll("[data-field]")].filter((node) => node.dataset.field === name);
    const clear = () => form?.querySelectorAll(".pick-fits, .pick-no, .pick-over").forEach((node) => node.classList.remove("pick-fits", "pick-no", "pick-over"));
    const begin = () => {
      dragged = true;
      ghost = h("div", { class: "pick-ghost" }, box.text);
      document.body.append(ghost);
      document.body.classList.add("picking");
      picker.active = null;
      for (const [name, target] of picker.open()) holder(name).forEach((node) => node.classList.add(pickFits(target, box) ? "pick-fits" : "pick-no"));
      scrolling = setInterval(() => { if (step) area.scrollBy(0, step); }, 16);
      draw(tr("Drop it on a marked field."));
    };
    const move = (event) => {
      if (!form || !live()) return stop();
      if (!ghost) {
        if (Math.hypot(event.clientX - start.clientX, event.clientY - start.clientY) < 5) return;
        begin();
      }
      ghost.style.left = `${event.clientX + 12}px`;
      ghost.style.top = `${event.clientY + 12}px`;
      const hit = document.elementFromPoint(event.clientX, event.clientY);
      const name = hit?.closest(".review-form [data-field]")?.dataset.field;
      over = picker.targets.has(name) ? name : null;
      form.querySelectorAll(".pick-over").forEach((node) => node.classList.remove("pick-over"));
      if (over) holder(over).forEach((node) => node.classList.add("pick-over"));
      const edge = area.getBoundingClientRect();
      const inside = event.clientX > edge.left && event.clientX < edge.right;
      step = inside && event.clientY < edge.top + 36 ? -9 : inside && event.clientY > edge.bottom - 36 ? 9 : 0;
      const closed = hit?.closest(".review-form details:not([open])") ?? null;
      if (closed !== fold) {
        clearTimeout(timer);
        fold = closed;
        if (closed) {
          timer = setTimeout(() => {
            closed.open = true;
            for (const [field, target] of picker.open()) holder(field).forEach((node) => node.classList.add(pickFits(target, box) ? "pick-fits" : "pick-no"));
          }, 450);
        }
      }
    };
    const stop = () => {
      clearTimeout(timer);
      clearInterval(scrolling);
      ghost?.remove();
      clear();
      document.body.classList.remove("picking");
      for (const [type, listener] of listeners) window.removeEventListener(type, listener, true);
    };
    const drop = () => {
      const dropped = ghost && live();
      stop();
      // The click after the drop comes first.
      setTimeout(() => { dragged = false; }, 0);
      if (!dropped) return;
      if (over) picker.use(over, box, page, boxes);
      else draw();
    };
    // The mouse button can still be down, and the next press starts anew.
    const abort = () => { const shown = ghost; stop(); if (shown) draw(); };
    const listeners = [["pointermove", move], ["pointerup", drop], ["pointercancel", abort], ["blur", abort],
      ["keydown", (event) => { if (event.key === "Escape" && ghost) { event.preventDefault(); event.stopPropagation(); abort(); } }]];
    for (const [type, listener] of listeners) window.addEventListener(type, listener, true);
  };
  const addBoxes = (page, found) => {
    page.boxes = found.boxes;
    page.problem = serverText(found.problem);
    page.buttons = new Map(found.boxes.map((box, index) => {
      const [left, top, right, bottom] = box.region;
      const button = h("button", { type: "button", class: "value-box", tabindex: index ? -1 : 0,
        style: `left:${left * 100}%;top:${top * 100}%;width:${(right - left) * 100}%;height:${(bottom - top) * 100}%`,
        // The field keeps the focus while a person chooses its value.
        onmousedown: (event) => event.preventDefault(),
        onpointerdown: (event) => drag(event, box, page.number, found.boxes),
        onclick: (event) => {
          // The Enter key also clicks, without a mouse.
          if (dragged && event.detail) return;
          if (picker.active) picker.use(picker.active, box, page.number, found.boxes);
          else menu(button, box, page.number, found.boxes);
        } });
      return [box, button];
    }));
    const buttons = [...page.buttons.values()];
    // One stop for the Tab key per page. The arrow keys go from value to value.
    page.area.addEventListener("keydown", (event) => {
      const at = buttons.indexOf(document.activeElement);
      const next = { ArrowDown: at + 1, ArrowRight: at + 1, ArrowUp: at - 1, ArrowLeft: at - 1, Home: 0, End: buttons.length - 1 }[event.key];
      if (at < 0 || !buttons[next]) return;
      event.preventDefault();
      buttons[at].tabIndex = -1;
      buttons[next].tabIndex = 0;
      buttons[next].focus();
    });
    page.area.append(...buttons);
  };
  const path = (number) => `/api/documents/${d.id}/payment/pages/${number}`;
  const READING = tr("Reading the values of the page…");
  let pictures = Promise.resolve();
  const unread = new Set();
  let busy = false;
  /** Reads one page at a time, first the one a person looks at, so that the rest of the app is not kept waiting. */
  const readPages = async () => {
    if (busy) return;
    busy = true;
    while (unread.size && live() && !leaving.signal.aborted) {
      const view = scroll.getBoundingClientRect();
      const visible = ({ area }) => { const place = area.getBoundingClientRect(); return place.bottom > view.top && place.top < view.bottom; };
      const page = [...unread].find(visible) ?? [...unread][0];
      unread.delete(page);
      try {
        addBoxes(page, await (await fetchHere(`${path(page.number)}/boxes`)).json());
      } catch { page.note.textContent ||= tr("The values of this page could not be read. Type them into the fields."); }
      if (live()) draw(message === READING ? undefined : message ?? undefined);
    }
    busy = false;
  };
  const loadPage = (page, picture) => {
    if (page.loading) return page.loading;
    // A scan can take a while to read, and its picture does not wait for that.
    // The values on the page are for filling in fields.
    if (can("editor")) {
      unread.add(page);
      readPages();
    }
    page.loading = pictures = pictures.then(async () => {
      if (leaving.signal.aborted) return;
      try {
        const url = URL.createObjectURL(await (picture ?? await fetchHere(path(page.number))).blob());
        page.image.onload = page.image.onerror = () => URL.revokeObjectURL(url);
        page.image.src = url;
        page.area.classList.remove("loading");
      } catch { page.note.textContent = tr("This page can't be shown here. Use Show PDF."); }
    });
    return page.loading;
  };
  const near = new IntersectionObserver((entries) => {
    for (const { isIntersecting, target } of entries) {
      if (!isIntersecting) continue;
      near.unobserve(target);
      loadPage([...pages.values()].find((page) => page.area === target));
    }
  }, { root: scroll, rootMargin: "400px" });
  /** Without pages, the PDF is shown as before. */
  const load = async () => {
    if (pages.size) return show("pages");
    if (started) return;
    started = true;
    const again = mode === "pdf";
    if (!again) show("pages", tr("Loading the document…"));
    try {
      const picture = await fetchHere(path(1));
      const count = Number(picture.headers.get("X-Document-Pages")) || 1;
      for (let number = 1; number <= count; number += 1) {
        const page = { number, image: h("img", { alt: tr`Page ${number}` }), note: h("p", { class: "muted small" }) };
        page.area = h("div", { class: "viewer-page loading" }, page.image);
        pages.set(number, page);
        list.append(page.area, page.note);
      }
      if (count === 20) list.append(h("p", { class: "muted small" }, tr("Only the first 20 pages can be shown here. Use Show PDF for more.")));
      const [first, ...others] = pages.values();
      if (mode === "pages" || again) show("pages", can("editor") ? READING : undefined);
      loadPage(first, picture);
      for (const page of others) near.observe(page.area);
    } catch (error) {
      waiting = error.status === 404;
      if (live()) show("pdf", error.status === 404 ? tr("Values can be picked once the text of the PDF is read.") : tr("The values of this PDF could not be read."));
    } finally { started = false; }
    if (wanted && live()) viewer.show(wanted);
    wanted = null;
  };
  const viewer = {
    id: d.id, org, element, draw, paint, load,
    contains: (node) => Boolean(node) && element.contains(node),
    // The text of a new PDF can arrive while its invoice is open.
    retry() { if (waiting && !pages.size) load(); },
    leave() { leaving.abort(); },
    // A small screen shows the document above the form, and a dialog covers it.
    ready: () => element.isConnected && innerWidth > 900 && !document.querySelector("dialog[open]"),
    async show(evidence) {
      if (started) { wanted = evidence; return; }
      const page = pages.get(evidence.page);
      if (!page) {
        const back = h("button", { type: "button", class: "btn sm", onclick: () => show(mode) }, tr("Close"));
        source.replaceChildren(h("div", { class: "viewer-bar" }, h("b", {}, tr`Page ${evidence.page}`),
          h("span", { class: "viewer-quote" }, evidence.quote || ""), back), sourcePage(d, evidence, org));
        frame.hidden = scroll.hidden = true;
        source.hidden = false;
        return;
      }
      if (mode !== "pages") show("pages");
      list.querySelectorAll(".payment-region").forEach((node) => node.remove());
      marked = null;
      draw(tr`Page ${evidence.page}${evidence.quote ? `: ${evidence.quote}` : ""}`);
      page.area.scrollIntoView({ block: "nearest" });
      loadPage(page);
      await page.loading;
      let { region } = evidence;
      if (!region && evidence.quote) {
        region = await fetchHere(`${path(page.number)}/place?quote=${encodeURIComponent(evidence.quote)}`)
          .then((response) => response.json()).then((found) => found.region, () => null);
      }
      if (!region || !live()) return;
      const [left, top, right, bottom] = region;
      const mark = h("div", { class: "payment-region", style: `left:${left * 100}%;top:${top * 100}%;width:${(right - left) * 100}%;height:${(bottom - top) * 100}%` });
      list.querySelectorAll(".payment-region").forEach((node) => node.remove());
      page.area.append(mark);
      mark.scrollIntoView({ block: "nearest" });
    },
  };
  picker.view = viewer;
  // The pane is not on the page yet.
  setTimeout(() => { if (live()) load(); }, 0);
  return viewer;
}
let openViewer = null;

/** A credit note has to be confirmed by a person. An answer is saved with the invoice. */
function creditNoteQuestion(d, heading, negative, org, answer) {
  if (!heading && !negative) return null;
  return h("div", { class: "notice" },
    h("p", {}, h("b", {}, tr("Is this a credit note? ")), heading ? tr`The document says “${heading.quote}”.` : tr("The total is negative.")),
    heading ? h("p", { class: "muted small" }, tr("Choose Invoice if the customer wrote this “Gutschrift” to pay the supplier.")) : null,
    h("div", { class: "row" },
      h("button", { type: "button", class: "btn sm", onclick: () => answer("refund") }, tr("Credit note")),
      h("button", { type: "button", class: "btn sm", onclick: () => answer("invoice") }, tr("Invoice")),
      heading ? h("button", { "data-reads": true, type: "button", class: "source-link", onclick: () => paymentSource(d, heading, org) }, tr`Page ${heading.page}`) : null));
}

/** What the invoice says about its vendor, as vendorUpdateNotice shows it. `now` has the values of the open form. */
function vendorUpdateFacts(d, data, now, org) {
  const suggestions = data.invoice_suggestions || {};
  const values = Object.fromEntries(Object.entries(INVOICE_VENDOR_FIELDS).map(([key, name]) => [key, now.value(name, suggestions[name]?.value)]));
  // Once a person changed an IBAN in the account rows, the rows win over what was found in the text.
  // Saving stores untouched rows too, so rows with the same IBANs say nothing about a review.
  const edits = now.accounts?.filter((account) => account.iban);
  const ibansOf = (accounts) => [...new Set(accounts.map((account) => plainIban(account.iban)))].sort();
  // The rows are only filled from these suggestions, and not from every account in the text.
  const suggested = (data.invoice_detail_suggestions?.details?.accounts || [])
    .map((account) => ({ iban: account.iban?.value })).filter((account) => account.iban);
  const rows = edits || data.invoice_details?.accounts?.filter((account) => account.iban);
  const reviewedAccounts = Boolean(rows) && ibansOf(rows).join() !== ibansOf(suggested).join();
  const read = new Set(ibansOf([...invoiceBankAccounts({ ...data, invoice_details: null }), ...(data.found_ibans || [])]));
  const found = reviewedAccounts ? [] : data.found_ibans || [];
  const vendor = S.vendors.find((vendor) => vendor.id === d.vendor_id);
  // People pay what the page shows, so a saved IBAN in the e-invoice data alone hides nothing.
  const onPage = found.filter(({ page }) => page).map(({ iban }) => iban);
  const onlyInData = (iban) => otherIban(vendor, onPage) && vendorIbans(vendor).includes(plainIban(iban));
  const labeled = (edits || invoiceBankAccounts(data))
    .filter((account) => reviewedAccounts || !onlyInData(account.iban))
    .map((account) => ({ ...account, labeled: !data.collection || !read.has(plainIban(account.iban)) }));
  const others = found.filter(({ iban }) => !onlyInData(iban)).map(({ iban, page }) => ({ iban, evidence: page ? { page, quote: iban } : null }));
  const evidence = Object.fromEntries(Object.entries(INVOICE_VENDOR_FIELDS).map(([key, name]) => {
    const suggestion = suggestions[name];
    return [key, suggestion?.value === values[key] && !suggestion?.e_invoice ? suggestion?.evidence : null];
  }));
  // If the vendor collects or collected the amount, a printed account is usually the customer's own.
  const accounts = ["direct_debit", "paid"].includes(now.method) ? [] : [...labeled, ...others];
  return [values, accounts, org, evidence];
}

function invoiceExports(d) {
  const exports = Object.entries(d.exports || {}).map(([id, e]) => {
    const dest = S.destinations.find((x) => x.id === id);
    return h("div", { class: "small" }, h("span", { class: "badge " + (e.status === "completed" ? "green" : e.status === "failed" ? "red" : "amber") }, STATES[e.status] || e.status), " ", dest ? dest.name || dest.type : tr("Removed destination"), " · ", fmtTime(e.timestamp), e.error ? h("div", { class: "muted" }, serverText(e.error)) : null, e.note ? h("div", { class: "muted" }, serverText(e.note)) : null, exportNextStep(dest, e), e.warnings?.length ? h("div", { class: "muted" }, tr`Missing recommended tags: ${e.warnings.map((g) => g.name).join(", ")}`) : null);
  });
  return exports.length ? field(tr("Exports"), h("div", { style: "display:grid;gap:6px" }, exports)) : null;
}

async function deleteInvoice(d) {
  await api("POST", "/api/documents/delete", { ids: [d.id] });
  toast(tr("Moved to Recently Deleted"));
  await reload("docs", "state");
  render();
}

/** Whether somebody closed the invoice without saving their changes. */
function unsavedInvoice(d) {
  const key = `${currentOrg}:${d.id}`;
  return S.ui.inboxInvoiceDrafts.has(key) || Object.keys(paymentDrafts.get(key)?.changes || {}).length > 0;
}

/** An accepted invoice as it is saved. Everything that can be changed is in a window, see showInvoiceWindow. */
function invoicePane(d) {
  // The server stops reading a scan that nobody looks at.
  openViewer?.leave();
  if (!d) {
    return h("section", { class: "pane" }, h("div", { class: "pane-empty" }, h("div", {}, icon("pointer", "big"), h("div", { style: "margin:10px 0 14px" }, tr("Choose an invoice to preview")),
      may("integrations:change") ? h("button", { class: "btn", onclick: (e) => addIntegrationMenu(e.currentTarget) }, icon("plus"), tr("Add Integration")) : null)));
  }
  const org = currentOrg, key = `${org}:${d.id}`;
  const open = () => { S.ui.editing = d.id; render(); };
  const draft = S.ui.inboxInvoiceDrafts.get(key);
  // An answer saves the type. An unsaved older choice must not undo it.
  const beforeAnswer = () => (type) => { if (type && draft?.values.type) draft.values.type = type; };
  const vendorUpdate = vendorUpdateNotice(d, async (send) => {
    // After a conflict, the notice has to show the vendor as it is now.
    try { await send(); } finally { await reload("vendors"); render(); }
  });
  const credit = (d.type || d.doc_type) === "refund";
  const facts = h("dl", { class: "invoice-facts" });
  const code = h("div", { class: "invoice-code" });
  const draw = (data) => {
    const fields = data?.invoice_details?.fields || {};
    const missing = [[tr("vendor"), d.vendor], [tr("invoice number"), d.invoice_id], [tr("date"), d.date], [tr("total"), String(d.amount ?? "")]].filter(([, value]) => !value).map(([label]) => label);
    const period = [fields.service_start, fields.service_end].filter(Boolean).map(fmtDate);
    const rows = [[tr("Missing"), missing.length ? h("span", { class: "badge amber" }, missing.join(", ")) : null],
      [tr("Type"), TYPE_LABELS[d.type || d.doc_type]], [tr("Invoice date"), d.date && fmtDate(d.date)], [tr("Due date"), fields.due_date && fmtDate(fields.due_date)],
      [tr("Cash discount"), fields.discount && !credit && (fields.discount_date ? tr`${fields.discount} until ${fmtDate(fields.discount_date)}` : fields.discount)],
      [tr("Service period"), [...new Set(period)].join(" – ")], [tr("Payment"), data && !credit ? invoicePayment(data) : null], [tr("Note"), d.note]];
    facts.replaceChildren(...rows.filter(([, value]) => value).flatMap(([label, value]) => [h("dt", {}, label), h("dd", {}, value)]));
  };
  draw(null);
  api("GET", `/api/documents/${encodeURIComponent(d.id)}/payment`).then((data) => {
    if (org !== currentOrg) return;
    draw(data);
    const method = data.invoice_details?.fields?.payment_method;
    if (!credit && !["direct_debit", "paid"].includes(method)) {
      const qr = paymentCode(d);
      code.replaceChildren(qr.element);
      qr.update(false);
    }
    const saved = d.metadata?.invoice_vendor_details || {};
    const reviewed = d.metadata?.invoice_ocr_reviewed || [];
    vendorUpdate.show(...vendorUpdateFacts(d, data, { value: (name, suggestion) => saved[name] || (reviewed.includes(name) ? "" : suggestion), method }, org));
  }).catch((error) => facts.append(h("dt", {}, tr("Payment")), h("dd", {}, tr`Not available: ${error.message}`)));
  return h("section", { class: "pane invoice-pane", "aria-label": tr("Invoice") },
    h("div", { class: "invoice-head" }, invoiceAvatar(d),
      h("div", { class: "invoice-title" }, h("h2", {}, d.vendor || tr("Unknown Vendor")), h("div", { class: "muted small" }, d.invoice_id || d.metadata?.file_name)),
      h("span", { class: "amount-big" }, money(d)),
      h("div", { class: "invoice-actions" },
        h("a", { class: "icon-btn", title: tr("Download"), "aria-label": tr("Download"), href: `/api/documents/${d.id}/pdf?download=1` }, icon("download", "ico")),
        only("editor", [h("button", { class: "btn sm danger", onclick: () => deleteInvoice(d).catch(fail) }, tr("Delete")),
          S.state?.erpConnection ? h("button", { class: "btn sm", onclick: () => erpPreview([d.id]).catch(fail) }, tr("ERP preview")) : null,
          h("button", { class: "btn sm", onclick: () => exportDialog([d.id]) }, tr("Export"))]),
        h("button", { class: "btn sm primary invoice-edit", onclick: open }, can("editor") ? tr("Edit") : tr("All details")))),
    h("div", { class: "invoice-notices" }, editable(
      unsavedInvoice(d) ? h("div", { class: "notice" }, h("p", {}, tr("You changed this invoice, but did not save it.")), h("div", { class: "row" },
        h("button", { class: "btn sm", onclick: open }, tr("Continue")),
        h("button", { class: "btn sm", onclick: () => { S.ui.inboxInvoiceDrafts.delete(key); paymentDrafts.delete(key); render(); } }, tr("Discard changes")))) : null,
      typeCheckNote(d, beforeAnswer), sameInvoiceNote(d, beforeAnswer), priceNotice(d), vendorUpdate.element)),
    h("iframe", { src: `/api/documents/${d.id}/pdf#toolbar=0&view=FitH`, title: tr("Invoice viewer") }),
    h("div", { class: "meta" }, facts, code, editable(
      field(tr("Tags"), tagEditor(d)), remindersLine(d.id), creditLinksLine(d.id), erpPaymentLine(d.id), erpLines(d.id), invoiceExports(d)),
      h("div", { class: "muted small invoice-origin" }, h("div", {}, tr`Added via ${providerLabel(d)} · ${fmtTime(d.created_at)}`, d.auto_accepted ? ` · ${tr("Accepted automatically")}` : "", d.email ? tr` · From: ${d.email.from_name} <${d.email.from_address}> · ${d.email.subject || tr("No subject")}` : ""),
        pdfTextLine(d))));
}

/** How an invoice is paid, and to which account. */
function invoicePayment(data) {
  const method = data.invoice_details?.fields?.payment_method;
  if (["direct_debit", "paid"].includes(method)) return PAYMENT_METHODS[method];
  const saved = data.review?.fields || {};
  const { values, reason } = paymentOffer(data, saved);
  const iban = Object.hasOwn(saved, "iban") ? saved.iban : values.iban?.candidate.value;
  const account = iban ? [printIban(iban), " ", h("span", { class: `badge ${saved.iban ? "green" : "amber"}` }, saved.iban ? tr("Confirmed") : tr("Not confirmed"))]
    : reason ? tr("The account is not clear yet") : tr("No bank account");
  return h("span", {}, PAYMENT_METHODS[method] ? `${PAYMENT_METHODS[method]} · ` : "", account);
}

/** For a page without the app, such as the sign-in. An open window would cover it. Its changes are kept, and the next page opens it again. */
function showInsteadOfPage(view) {
  $(".invoice-window")?.remove();
  $("#root").inert = false;
  $("#root").replaceChildren(view);
}

/** Opens, updates or removes the window for the invoice S.ui.editing. It is outside of the page, so that it stays while the list loads. */
function drawInvoiceWindow(onInvoices) {
  const id = onInvoices ? S.ui.editing : null;
  if (!id) {
    S.ui.editing = null;
    closeInvoiceWindow();
    return;
  }
  const request = invoiceResults;
  if (!request?.data && !request?.error) return;
  const listed = request.data?.docs.find((doc) => doc.id === id);
  if (listed) return showInvoiceWindow(listed);
  // A new tag or vendor can take the invoice out of a filtered list. Its window stays open.
  const org = currentOrg;
  api("POST", "/api/invoices", { ids: [id] }).then(({ docs }) => {
    if (org !== currentOrg || S.ui.editing !== id || invoiceResults !== request || loginVisible) return;
    if (docs[0]) return showInvoiceWindow(docs[0], true);
    S.ui.editing = null;
    closeInvoiceWindow();
    toast(tr("This invoice is no longer under All Invoices"), true);
  }).catch(fail);
}

function closeInvoiceWindow() {
  const open = $(".invoice-window");
  $("#root").inert = false;
  if (!open) return;
  open.remove();
  $(".invoice-edit")?.focus({ preventScroll: true });
}

function showInvoiceWindow(d, unlisted = false) {
  const old = $(".invoice-window");
  const scroller = old && reviewScroller($(".pane", old));
  const top = scroller ? scroller.inboxScrollTarget ?? scroller.scrollTop : 0;
  const focused = old?.contains(document.activeElement);
  const review = {};
  const close = () => {
    if (!review.retainDraft()) return;
    // The view of the invoice says this too, but another invoice is behind the window now.
    if (unlisted && unsavedInvoice(d)) toast(tr`${d.vendor || tr("Unknown Vendor")} ${d.invoice_id || ""} has changes that are not saved, and the filters hide it now.`, true);
    S.ui.editing = null;
    render();
  };
  const pane = docPane(d, { window: true, saved: () => { S.ui.editing = null; },
    close: h("button", { type: "button", class: "btn sm", onclick: close }, tr("Close")) }, review);
  const element = h("div", { class: "invoice-window", onmousedown: (event) => { if (event.target === element) close(); },
    onkeydown: (event) => { if (event.key === "Escape" && !event.defaultPrevented) close(); } },
    h("div", { class: "invoice-window-box", role: "dialog", "aria-modal": "true", "aria-label": tr`Details of ${d.vendor || tr("Unknown Vendor")} ${d.invoice_id || ""}`.trim(), tabindex: -1 }, pane));
  old?.remove();
  document.body.append(element);
  $("#root").inert = true;
  if (top > 0) restoreInboxReviewScroll(reviewScroller(pane), top);
  if (!old || focused || document.activeElement === document.body) $(".invoice-window-box", element).focus({ preventScroll: true });
}

/** The document beside a form with all its values: in the Inbox, and for an accepted invoice in a window (`extra.window`). */
function docPane(d, extra, review, sourceLabel) {
  // The server stops reading a scan that nobody looks at.
  openViewer?.leave();
  const f = {
    invoice_id: inp(d.invoice_id, { "aria-label": tr("Invoice ID") }), date: h("input", { type: "date", value: d.date }),
    amount: inp(d.amount, { inputmode: "decimal", "aria-label": tr("Invoice total") }), currency: inp(d.currency || "", { maxlength: 3, placeholder: tr("EUR"), style: "text-transform:uppercase" }),
    type: sel(d.type || d.doc_type, Object.entries(TYPE_LABELS)), note: h("textarea", { placeholder: tr("Add a note..."), style: "min-height:50px" }, d.note || ""),
  };
  const invoiceLabels = { vendor: tr("Vendor"), invoice_id: tr("Invoice ID"), date: tr("Date"), amount: tr("Invoice total"), currency: tr("Currency") };
  const vendorLabels = { vendor_address: tr("Address"), vendor_vat_id: tr("VAT ID"), vendor_tax_id: tr("Tax ID"), vendor_email: tr("Email"), vendor_phone: tr("Phone"), vendor_website: tr("Website") };
  const labels = { ...invoiceLabels, ...vendorLabels };
  const draftKey = `${currentOrg}:${d.id}`;
  const picks = valuePicker();
  const retained = S.ui.inboxInvoiceDrafts.get(draftKey);
  const savedVendorDetails = d.metadata?.invoice_vendor_details || {};
  for (const name of Object.keys(vendorLabels)) f[name] = inp(savedVendorDetails[name] || "");
  const reviewed = new Set(d.metadata?.invoice_ocr_reviewed || []);
  const edited = new Set(retained?.edited);
  for (const [name, value] of Object.entries(retained?.values || {})) f[name].value = value;
  const selectedSources = { ...retained?.sources };
  let savedSources = {};
  let sourceOrg = currentOrg;
  const sources = {};
  const selectedSlots = {};
  const suggested = {};
  // Fields with one value in the place from earlier invoices, and another one that the page clearly names.
  let differing = {};
  const paintSource = (name) => {
    let source = Object.hasOwn(selectedSources, name) ? selectedSources[name] : savedSources[name];
    source = knownSource(name, source, suggested[name], f[name].value);
    selectedSlots[name].replaceChildren(fieldSource(d, source, labels[name] || (name === "type" ? tr("Type") : tr("Note")), sourceOrg));
  };
  const paintHint = (name) => {
    if (!labels[name]) return;
    const offered = differing[name] || [suggested[name]];
    sources[name].replaceChildren(...offered.map((suggestion) => suggestionHint(d, name, suggestion, f[name].value, labels[name], sourceOrg, () => {
      f[name].value = suggestion.value;
      edited.add(name);
      selectedSources[name] = invoiceCandidateSource(suggestion);
      paintSource(name);
      paintHint(name);
      retainDraft();
      if (name === "amount") askForType();
      if (Object.hasOwn(vendorLabels, name)) showVendorUpdate();
      summarize();
    })));
  };
  for (const name of Object.keys(f)) {
    const input = f[name];
    const onEdit = () => {
      edited.add(name);
      selectedSources[name] = { kind: "manual" };
      paintSource(name);
      paintHint(name);
      retainDraft();
      if (name === "type" || name === "amount") askForType();
      summarize();
      if (Object.hasOwn(vendorLabels, name)) showVendorUpdate();
    };
    if (name === "type") input.onchange = onEdit;
    else input.addEventListener("input", onEdit);
    sources[name] = h("div", { class: "invoice-source" });
    selectedSlots[name] = h("div", { class: "invoice-source field-origin" });
    paintSource(name);
    if (labels[name] && name !== "currency") {
      picks.add(name, {
        label: vendorLabels[name] ? tr`Vendor ${language === "en" ? vendorLabels[name].replace(/^[A-Z](?=[a-z])/, (letter) => letter.toLowerCase()) : vendorLabels[name]}` : labels[name],
        kind: { date: "date", amount: "amount", vendor_email: "email", vendor_phone: "phone", vendor_website: "website" }[name] || "text", input,
        evidence: () => placeOfSource(knownSource(name, Object.hasOwn(selectedSources, name) ? selectedSources[name] : savedSources[name], suggested[name], input.value)),
        mark(evidence) {
          selectedSources[name] = { kind: "manual", evidence };
          paintSource(name);
          retainDraft();
          picks.changed();
        },
        snapshot() {
          return { value: input.value, edited: edited.has(name), chosen: Object.hasOwn(selectedSources, name), source: selectedSources[name] };
        },
        restore(before) {
          input.value = before.value;
          if (!before.edited) edited.delete(name);
          if (before.chosen) selectedSources[name] = before.source;
          else delete selectedSources[name];
          paintSource(name);
          paintHint(name);
          retainDraft();
          if (name === "amount") askForType();
          summarize();
          if (Object.hasOwn(vendorLabels, name)) showVendorUpdate();
        },
      });
    }
  }
  const paths = {
    vendor: "issuer.name", invoice_id: "invoice_details.invoice_number", date: "invoice_details.issue_date",
    amount: "totals.total", currency: "totals.currency", vendor_address: "issuer.address",
    vendor_vat_id: "issuer.vat_number", vendor_tax_id: "issuer.tax_number", vendor_email: "issuer.email",
    vendor_phone: "issuer.phone", vendor_website: "issuer.website",
  };
  const controls = Object.fromEntries(Object.entries(labels)
    .filter(([name]) => name !== "vendor")
    .map(([name, label]) => [paths[name], field(label, h("div", { "data-field": name }, f[name], selectedSlots[name], sources[name]))]));
  // A heading or a negative total alone does not prove a credit note, so a person decides.
  const typeQuestion = h("div", { role: "status" });
  let creditHeading = null;
  const askForType = () => {
    // The question about the whole document is asked by typeCheckNote, and only once.
    const answered = ["asked", "answered"].includes(d.type_check?.state) || edited.has("type") || savedSources.type?.kind === "manual";
    const question = d.status === "pending" && f.type.value === "invoice" && !answered
      ? creditNoteQuestion(d, creditHeading, Number(f.amount.value) < 0, sourceOrg, (type) => { f.type.value = type; f.type.onchange(); }) : null;
    typeQuestion.replaceChildren(...(question ? [question] : []));
    detailEditor.creditNote(f.type.value === "refund");
  };
  // What an invoice needs before it can be accepted. The server checks the same in src/required.rs.
  const requiredNote = h("p", { class: "required-note small", role: "status", hidden: true });
  const required = () => {
    const filled = (name) => String(f[name].value ?? "").trim();
    const { input, label } = detailEditor.payment;
    return [[labels.vendor, picker.title, d.vendor_id, picker.element],
      ...["invoice_id", "date", "amount", "currency"].map((name) => [labels[name], f[name], filled(name), controls[paths[name]], paths[name]]),
      [label, input, input.value || f.type.value !== "invoice", detailEditor.payment.element]]
      .map(([label, input, value, element, path]) => ({ label, input, element, path, missing: !value && f.type.value !== "other" }));
  };
  const showMissing = () => {
    // Saved values arrive with the details of the payment.
    // A payment reminder needs none of them.
    if (!paymentEvidence || reminderState(d) === "certain") return;
    const all = required(), missing = all.filter((one) => one.missing);
    for (const { element, input, missing } of all) {
      element.classList.toggle("is-missing", missing);
      input.setAttribute("aria-invalid", String(missing));
    }
    detailEditor.show(missing.map(({ path }) => path).filter(Boolean));
    const names = missing.map(({ label, input }, i) => [i ? ", " : "", h("button", { type: "button", class: "source-link", onclick: () => input.focus() }, label)]);
    requiredNote.replaceChildren(...missing.length ? trParts`Missing: ${names}`.flat(Infinity) : []);
    requiredNote.hidden = !missing.length;
    extra?.accept?.classList.toggle("waits", missing.length > 0);
  };
  const typeField = field(tr("Type"), h("div", {}, f.type, selectedSlots.type));
  const detailEditor = invoiceDetailEditor(d, controls, retained?.details, retained?.detailSources, () => { retainDraft(); summarize(); showVendorUpdate(); }, typeField, picks);
  let savedAmount = String(d.amount ?? "");
  let saving = false;
  let paymentEvidence;
  let suggestedVendor;
  let payment;
  let reviewPane;
  let summarize = () => {};
  const amount = h("span", { class: "amount-big" });
  const vendorUpdate = vendorUpdateNotice(d, async (send) => {
    if (saving) throw new Error(tr("Wait for the invoice to finish saving."));
    // After a conflict, the notice has to show the vendor as it is now.
    try { await send(); } finally { await reload("vendors"); showVendorUpdate(); }
    if (saving || reviewPane.isConnected === false) return;
    retainDraft();
    render();
  });
  const showVendorUpdate = () => {
    if (!paymentEvidence) return;
    vendorUpdate.show(...vendorUpdateFacts(d, paymentEvidence, {
      value: (name, suggestion) => f[name].value || (edited.has(name) || reviewed.has(name) ? "" : suggestion),
      accounts: detailEditor.patch(false).accounts, method: detailEditor.paymentMethod(),
    }, sourceOrg));
  };
  askForType();
  const receiveInvoiceSuggestions = (data, org) => {
    paymentEvidence = data;
    sourceOrg = org;
    savedSources = data.invoice_field_sources || {};
    const layout = data.template ?? null;
    const savedDetails = data.invoice_details?.fields || {};
    const detailed = data.invoice_detail_suggestions?.details?.fields || {};
    if (Object.hasOwn(savedDetails, "total") && !edited.has("amount")) {
      savedAmount = savedDetails.total ?? "";
      f.amount.value = savedAmount;
    }
    detailEditor.receive(data, org);
    creditHeading = data.invoice_detail_suggestions?.credit_note ?? null;
    differing = data.differing_places || {};
    for (const [name, label] of Object.entries(labels)) {
      let suggestion = data.invoice_suggestions?.[name];
      if (name === "vendor") {
        suggestedVendor = suggestion?.value;
        picker.suggest(suggestion, org, savedSources.vendor);
        continue;
      }
      // A template can leave out a required field. If it is still empty, what BillCraft read is shown anyway.
      const leftOut = layout && !layout.includes(paths[name]);
      if (leftOut && (d.status !== "pending" || Object.hasOwn(vendorLabels, name) || f[name].value)) continue;
      if (name === "amount") {
        suggestion = detailed.total ?? (detailed.outstanding_balance ? null : suggestion);
      }
      const input = f[name];
      sources[name].replaceChildren();
      suggested[name] = suggestion;
      // Until the first save, a file from an email or an upload has the day it arrived.
      const arrival = name === "date" && ["email", "local"].includes(d.provider) && !d.invoice_id && !savedSources.date && !retained?.values.date;
      // The page shows two days, so a person has to choose.
      if (differing[name] && arrival && d.status === "pending" && !edited.has(name)) input.value = "";
      if (!suggestion) continue;
      if (d.status === "pending" && (!input.value || arrival) && !edited.has(name) && !reviewed.has(name)
        && (name !== "amount" || !Object.hasOwn(savedDetails, "total"))) {
        input.value = suggestion.value;
        selectedSources[name] = invoiceCandidateSource(suggestion);
        if (leftOut) detailEditor.show([paths[name]]);
      }
    }
    Object.keys(f).forEach((name) => { paintSource(name); paintHint(name); });
    summarize();
    if (!data.invoice_text_pending) picks.ready();
    askForType();
    showVendorUpdate();
  };
  const saved = { ...savedVendorDetails, invoice_id: d.invoice_id,
    date: d.date, currency: d.currency, type: d.type || d.doc_type, note: d.note };
  const changed = (name) => edited.has(name)
    || String(f[name].value ?? "") !== String((name === "amount" ? savedAmount : saved[name]) ?? "");
  const changedFields = () => Object.entries(f).filter(([name]) => changed(name));
  const retainDraft = () => {
    const fields = changedFields();
    if (fields.length || detailEditor.hasChanges()) {
      S.ui.inboxInvoiceDrafts.set(draftKey, { edited: [...edited], details: detailEditor.patch(false), detailSources: detailEditor.sourcePatch(false),
        sources: { ...selectedSources }, values: Object.fromEntries(fields.map(([name, input]) => [name, input.value])) });
    } else {
      S.ui.inboxInvoiceDrafts.delete(draftKey);
    }
  };
  const draft = () => {
    const invoice_details = detailEditor.patch();
    if (changed("amount")) {
      (invoice_details.fields ??= {}).total = f.amount.value.trim() || null;
    }
    return {
      invoice_ocr_reviewed: Array.from(edited),
      invoice_picks: invoicePicks({ ...detailEditor.sourcePatch(false), ...selectedSources }),
      invoice_field_sources: {
        ...detailEditor.sourcePatch(),
        ...Object.fromEntries(Object.entries(selectedSources).map(([name, source]) => [name, invoiceSourcePatch(source)])),
      },
      invoice_vendor_details: Object.fromEntries(Object.keys(vendorLabels)
        .filter(changed).map((name) => [name, f[name].value])),
      invoice_details,
      invoice_id: f.invoice_id.value,
      date: f.date.value || (edited.has("date") ? null : undefined),
      amount: changed("amount") && !f.amount.value.trim() ? null : undefined,
      currency: f.currency.value.toUpperCase(), type: f.type.value, note: f.note.value,
    };
  };
  const picker = inboxVendorPicker(d, async (assignment) => {
    if (saving) throw new Error(tr("Wait for the invoice to finish saving."));
    await api("PATCH", `/api/documents/${d.id}/vendor`, { previous_vendor_id: d.vendor_id ?? null, ...assignment });
    retainDraft();
    toast(assignment.action === "clear" ? tr("Vendor assignment cleared") : tr("Vendor assigned"));
    await reload("docs", "vendors");
    render();
    if (d.auto_accepted) askToStopAutoAccept(d);
  }, () => {
    const details = Object.fromEntries(Object.entries(INVOICE_VENDOR_FIELDS).map(([fieldName, source]) => [fieldName, f[source].value]));
    return { fields: { ...details, name: suggestedVendor || d.vendor || d.email?.from_name || "" },
      accounts: invoiceBankAccounts(paymentEvidence), doc: d, org: currentOrg };
  });
  review.hasUnsavedChanges = () => saving || changedFields().length > 0 || detailEditor.hasChanges();
  // Nothing is saved or accepted while a required field is empty.
  review.complete = async () => {
    await payment?.paymentReady;
    const open = paymentEvidence ? required().find((one) => one.missing) : null;
    if (!open) return true;
    // The form takes over what is read only while nobody works in the payment details.
    if (paymentEvidence.text_pending || paymentEvidence.invoice_text_pending || ["queued", "processing"].includes(paymentEvidence.status)) {
      toast(tr("BillCraft is still reading this invoice. Wait a moment, or fill in what is missing."));
      return false;
    }
    // The line above the buttons says what is missing. A message would cover it.
    open.input.focus();
    return false;
  };
  // Accept also saves what the form shows.
  review.save = async () => {
    if (saving) return stillSaving();
    if (payment?.savePayment && !(await payment.savePayment())) return false;
    return !review.hasUnsavedChanges() || save(true);
  };
  review.retainDraft = () => {
    if (saving) {
      toast(tr("Wait for the invoice to finish saving."), true);
      return false;
    }
    retainDraft();
    return true;
  };
  const saveError = h("p", { class: "notice small", role: "alert", hidden: true });
  const stillSaving = () => {
    toast(tr("BillCraft is still saving. Try again in a moment."), true);
    return false;
  };
  const holdForAnswer = () => {
    if (saving) throw new Error(tr("Wait for the invoice to finish saving."));
    saving = true;
    // A save can already wait for the payment details, or the page is not drawn again. This form
    // must not undo the answer then.
    return (answered) => {
      if (answered) f.type.value = answered;
      saving = false;
    };
  };
  const save = async (accepting = false) => {
    if (saving) return stillSaving();
    saving = true;
    if (!accepting && payment?.savePayment && !(await payment.savePayment())) {
      saving = false;
      return false;
    }
    picks.saved();
    saveError.hidden = true;
    const patch = draft();
    const touched = changedFields().map(([name]) => name);
    detailEditor.submit(true);
    try {
      try {
        await api("PATCH", `/api/documents/${d.id}`, patch);
      } catch (error) {
        detailEditor.submit(false);
        // An analysis can have finished in the meantime.
        if (paymentEvidence) detailEditor.receive(paymentEvidence, sourceOrg);
        throw error;
      }
      const unchanged = JSON.stringify(draft()) === JSON.stringify(patch);
      const corrected = d.auto_accepted && (Object.keys(patch.invoice_details).length > 0 || touched.some((name) => name !== "note"));
      if (unchanged) S.ui.inboxInvoiceDrafts.delete(draftKey);
      if (accepting) {
        // If the invoice stays in the Inbox after all, it must open with the saved values.
        await reload("docs", "vendors");
        if (!unchanged) toast(tr("The invoice was changed while it was being saved. Check it, then accept it again."), true);
        return unchanged;
      }
      toast(tr("Saved"));
      await reload("docs", "vendors");
      if (reviewPane.isConnected !== false && JSON.stringify(draft()) === JSON.stringify(patch)) {
        extra?.saved?.();
        render();
      }
      if (corrected) askToStopAutoAccept(d);
      return true;
    } catch (e) {
      saveError.textContent = e.message;
      saveError.hidden = false;
      return false;
    }
    finally { saving = false; }
  };
  const reading = reviewFold(d, tr("How this was read"));
  const added = h("div", { class: "muted small" }, tr`Added via ${sourceLabel ?? providerLabel(d)} · ${fmtTime(d.created_at)}`,
    d.email ? tr` · From: ${d.email.from_name} <${d.email.from_address}> · ${d.email.subject || tr("No subject")}` : "");
  const readingNodes = h("div", {});
  const typeCheck = typeCheckNote(d, (type) => {
    const done = holdForAnswer();
    if (edited.has("type")) f.type.value = type;
    retainDraft();
    return done;
  });
  const asked = d.type_check?.state === "asked";
  reading.element.children[1].append(added, pdfTextLine(d) ?? "", asked ? "" : typeCheck ?? "", readingNodes);
  const paymentNotices = h("div", {});
  payment = paymentPanel(d, receiveInvoiceSuggestions, undefined, false, { notices: paymentNotices, method: { element: detailEditor.parts.payment, value: detailEditor.paymentMethod }, dueDate: detailEditor.dueDate, reading: readingNodes, summary: reading.summary, accounts: detailEditor.accounts, picks });
  const tags = reviewFold(d, tr("Tags"), tagEditor(d));
  const missing = (d.missing_groups || []).map((group) => group.name);
  const tagged = effectiveTagNames(d);
  tags.summary(tagged.join(", ") || tr("None"), missing.length ? tr`Missing: ${missing.join(", ")}` : null);
  const { items, vendor, recipient, other } = detailEditor.parts;
  const folds = {
    items: reviewFold(d, tr("Line items and tax"), items),
    vendor: reviewFold(d, tr("Vendor on the invoice"), vendor, picker.evidence),
    recipient: reviewFold(d, tr("Bill to"), recipient),
    other: reviewFold(d, tr("Order, terms and note"), other, field(tr("Note"), h("div", {}, f.note, selectedSlots.note))),
  };
  summarize = () => {
    const total = Number(f.amount.value);
    amount.textContent = String(f.amount.value ?? "").trim() && Number.isFinite(total) ? money({ ...d, amount: total, currency: f.currency.value.toUpperCase() || d.currency }) : "";
    const open = (names, part) => names.filter((name) => (differing[name] ? !f[name].value : suggested[name] && !sameValue(name, suggested[name].value, f[name].value))).length + detailEditor.differing(part);
    const check = (count) => count ? tr`${count} to check` : null;
    const texts = detailEditor.summaries();
    folds.items.summary(texts.items, check(open([], "items")));
    folds.vendor.summary(f.vendor_vat_id.value || Object.keys(vendorLabels).map((name) => f[name].value).find(Boolean), check(open(Object.keys(vendorLabels), "vendor")));
    folds.recipient.summary(texts.recipient, check(open([], "recipient")));
    folds.other.summary([texts.other, f.note.value.trim()].filter(Boolean).join(", "), check(open([], "other")));
    folds.recipient.element.hidden = recipient.hidden;
    showMissing();
    payment?.drawSummary?.();
    picks.changed();
  };
  // The notice about the vendor says more about another IBAN than the note in the list.
  const mailNote = d.status !== "pending" ? null : notAnInvoice(d) || ["waiting", "uncertain"].includes(d.email?.check?.verdict) ? mailCheckNote(d) : serverText(d.email?.check?.remembered);
  // The view behind the window has the actions and what happened after the invoice was accepted.
  const more = extra?.window ? null : h("button", { type: "button", class: "btn", "aria-haspopup": "true", onclick: () => {
    const item = (label, onclick, attrs = {}) => h("button", { type: "button", class: "mi", onclick: () => { close(); return onclick(); }, ...attrs }, label);
    const close = popup(more, [
      item(tr("Download"), () => h("a", { href: `/api/documents/${d.id}/pdf?download=1` }).click()),
      can("editor") ? item(tr("Export…"), () => exportDialog([d.id])) : null,
      S.state?.erpConnection && can("editor") ? item(tr("ERP preview"), () => erpPreview([d.id]).catch(fail)) : null,
      can("editor") ? item(tr("Delete"), () => deleteInvoice(d), { class: "mi danger" }) : null,
    ]);
  } }, tr("More"));
  const viewer = openViewer = reviewViewer(d, picks);
  const pane = reviewPane = h("section", { class: "pane review-pane" }, viewer.element,
    h("section", { class: "review-form", "aria-label": tr("Invoice details") },
      h("div", { class: "review-head" },
        h("div", { class: "review-title" }, h("h2", {}, d.vendor || tr("Unknown Vendor")),
          h("div", { class: "muted small" }, `${sourceLabel ?? providerLabel(d)} · ${fmtTime(d.created_at)}`)),
        amount, extra?.close),
      h("div", { class: "review-scroll" }, editable(
        h("div", { class: "review-questions" }, mailNote ? h("div", { class: "notice" }, h("p", {}, mailNote), extra?.confirm) : null, asked ? typeCheck : null, sameInvoiceNote(d, () => {
          const done = holdForAnswer();
          retainDraft();
          return done;
        }), priceNotice(d), typeQuestion, paymentNotices, vendorUpdate.element),
        picker.element, detailEditor.parts.main, payment,
        h("div", {}, tags.element, Object.values(folds).map((fold) => fold.element), reading.element),
        extra?.window ? null : [remindersLine(d.id), creditLinksLine(d.id), erpPaymentLine(d.id), erpLines(d.id), invoiceExports(d)])),
      h("div", { class: "review-bar" }, saveError, only("editor", requiredNote), h("div", { class: "row" }, more, h("span", { class: "spacer" }), only("editor", [extra?.before,
        h("button", { class: extra?.window ? "btn primary" : "btn", onclick: () => save() }, tr("Save")), extra?.accept])))));
  summarize();
  return pane;
}

function invoiceDetailEditor(d, basicControls, draft, draftSources = {}, rememberDraft, typeField, picks) {
  const scalarPaths = {
    due_date: "invoice_details.due_date", payment_terms: "invoice_details.payment_terms",
    po_number: "invoice_details.po_number", project: "invoice_details.project",
    recipient_name: "recipient.name", attention: "recipient.attention", billing_address: "recipient.address",
    subtotal: "totals.subtotal", outstanding_balance: "totals.total_due",
    service_start: "invoice_details.service_start", service_end: "invoice_details.service_end",
    credited_invoice: "invoice_details.credited_invoice", payment_method: "invoice_details.payment_method",
    discount: "invoice_details.discount", discount_date: "invoice_details.discount_date",
  };
  // BillCraft reads these itself, so an invoice template neither has nor hides them.
  // Two values that belong together, so that nobody saves only one of them.
  const PAIRS = [["service_start", "service_end"], ["discount", "discount_date"]];
  const together = (name) => PAIRS.find((pair) => pair.includes(name)) || [name];
  const paired = (name) => together(name).length > 1;
  const ownPaths = [...PAIRS.flat(), "credited_invoice", "payment_method"].map((name) => scalarPaths[name]);
  let layout = null;
  let layoutKey;
  const scalarInputs = {};
  const usualPayment = h("div", { class: "suggestion usual-payment", hidden: true });
  const scalarSources = {};
  const scalarControls = {};
  // Required fields that the template leaves out. They stay once they were shown.
  const shownAnyway = new Set();
  const changedFields = new Set();
  const savedFields = {};
  const prefilled = {};
  const selected = {};
  let savedSources = {};
  let sourceOrg;
  let isCreditNote = false;
  let latest;
  const makeInput = (label, kind, value, oninput) => {
    const attrs = { "aria-label": label, oninput };
    if (kind === "multiline") return h("textarea", { ...attrs, value }, value);
    if (kind === "method") return sel(value, [["", tr("Not clear yet")], ...Object.entries(PAYMENT_METHODS)], attrs);
    return inp(value, { ...attrs, type: kind === "date" ? "date" : "text",
      inputmode: kind === "decimal" ? "decimal" : undefined });
  };
  const scalar = (name, label, kind) => {
    const path = `fields.${name}`;
    const indicator = h("div", { class: "invoice-source field-origin" });
    const suggestions = h("div", { class: "invoice-source" });
    const paint = () => {
      const source = knownSource(name, Object.hasOwn(selected, path) ? selected[path] : savedSources[path], latest?.candidate(name), scalarInputs[name].value);
      indicator.replaceChildren(fieldSource(d, source, label, sourceOrg));
      paintHint(name);
      if (name === "payment_method") drawUsualPayment();
    };
    const input = makeInput(label, kind, draft?.fields?.[name] ?? "", () => {
      // The dates of a period belong together, so a later suggestion must not replace only one.
      // Before the saved details arrive, the other date is still empty.
      for (const key of together(name)) if (key === name || scalarInputs[key].value) changedFields.add(key);
      selected[path] = { kind: "manual" };
      paint();
      rememberDraft();
    });
    if (Object.hasOwn(draft?.fields || {}, name)) {
      changedFields.add(name);
      // The other date of an edited period keeps its saved source.
      if (!paired(name) || Object.hasOwn(draftSources, path)) selected[path] = draftSources[path] ?? null;
    }
    scalarInputs[name] = input;
    scalarSources[name] = { label, suggestions, paint };
    paint();
    // A choice is no value that a page shows.
    if (kind !== "method") picks?.add(name, {
      label, kind: { date: "date", decimal: "amount" }[kind] || "text", input,
      evidence: () => placeOfSource(knownSource(name, Object.hasOwn(selected, path) ? selected[path] : savedSources[path], latest?.candidate(name), input.value)),
      mark(evidence) {
        selected[path] = { kind: "manual", evidence };
        paint();
        rememberDraft();
      },
      snapshot() {
        const names = together(name);
        return { value: input.value, names, changed: names.filter((key) => changedFields.has(key)), chosen: Object.hasOwn(selected, path), source: selected[path] };
      },
      restore(before) {
        input.value = before.value;
        for (const key of before.names) if (!before.changed.includes(key)) changedFields.delete(key);
        if (before.chosen) selected[path] = before.source;
        else delete selected[path];
        paint();
        rememberDraft();
      },
    });
    scalarControls[scalarPaths[name]] = field(label, h("div", { "data-field": name }, input, indicator, suggestions, name === "payment_method" ? usualPayment : null));
  };
  // Why the usual way of the vendor does not count here, or an offer to remember another one.
  const drawUsualPayment = () => {
    const input = scalarInputs.payment_method;
    const vendor = S.vendors.find((known) => known.id === d.vendor_id);
    const source = Object.hasOwn(selected, "fields.payment_method") ? selected["fields.payment_method"] : savedSources["fields.payment_method"];
    const value = input.value;
    const usual = latest?.usual;
    let content = [];
    if (!vendor || pointless("payment_method")) content = [];
    else if (!value && ["differs", "unread"].includes(usual?.state)) {
      const method = PAYMENT_METHODS[usual.method], says = PAYMENT_METHODS[usual.document];
      content = [usual.state === "unread" ? tr`Usual for ${vendor.name}: ${method}. BillCraft could not read all of this invoice, so check how it is paid.`
        : says ? tr`Usual for ${vendor.name}: ${method}. This invoice says something else: ${says}. Check it and choose.`
        : usual.document === "open" ? tr`Usual for ${vendor.name}: ${method}. But this invoice still expects money. Check it and choose.`
        : tr`Usual for ${vendor.name}: ${method}. But this invoice names another way to pay. Check it and choose.`,
      usual.words ? h("div", { class: "muted" }, tr`“${usual.words}”`) : null];
    } else if (value && source?.kind === "manual" && value !== (vendor.usual_payment || "") && can("editor")) {
      const before = vendor.usual_payment;
      content = [before ? tr`New invoices of ${vendor.name} can start with “${PAYMENT_METHODS[value]}” instead of “${PAYMENT_METHODS[before]}”.` : tr`New invoices of ${vendor.name} can start with “${PAYMENT_METHODS[value]}”.`, " ",
        h("button", { type: "button", class: "source-link", onclick: async () => {
          try {
            if (currentOrg !== sourceOrg) throw new Error(tr("The organization changed. Open the invoice again."));
            await api("PATCH", `/api/vendors/${vendor.id}`, { usual_payment: value, expected: { usual_payment: before || "" } });
            // The reason was about the earlier default.
            if (latest) latest.usual = null;
            toast(tr`${vendor.name} updated`);
          } catch (error) { fail(error); }
          // After a conflict, the offer has to show the vendor as it is now.
          await reload("vendors");
          drawUsualPayment();
        } }, tr("Remember"))];
    }
    usualPayment.replaceChildren(...content.filter(Boolean));
    usualPayment.hidden = !content.length;
  };
  // The number of an original invoice means nothing for an ordinary invoice, and nobody pays a credit note.
  const OF_TYPE = ["credited_invoice", "payment_method", "discount", "discount_date"];
  const pointless = (name) => OF_TYPE.includes(name) && isCreditNote === (name !== "credited_invoice");
  const differs = (name) => {
    const candidate = latest?.candidate(name);
    // The document does not show the usual way of the vendor.
    if (!candidate || candidate.vendor || pointless(name)) return null;
    return sameValue(name, candidate.value, scalarInputs[name].value) ? null : candidate;
  };
  const paintHint = (name) => {
    if (!latest) return;
    const { label, suggestions } = scalarSources[name];
    const offered = latest.differing(name) || [differs(name)];
    suggestions.replaceChildren(...offered.map((offer, index) => suggestionHint(d, name, offer, scalarInputs[name].value, label, sourceOrg, () => {
      const candidate = (key) => latest.differing(key)?.[index] ?? latest.candidate(key);
      // The dates of a period belong together.
      const names = together(name).filter(candidate);
      for (const key of names) {
        scalarInputs[key].value = candidate(key).value;
        changedFields.add(key);
        selected[`fields.${key}`] = invoiceCandidateSource(candidate(key));
      }
      names.forEach((key) => scalarSources[key].paint());
      rememberDraft();
    })));
  };
  const group = (name, title, rowLabel, columns) => {
    const groupPath = name === "accounts" ? "payment_details" : name;
    const rows = new Map();
    const visible = () => layout === null ? columns : layout.map((path) =>
      columns.find(([key]) => path === `${groupPath}.${key}`)).filter(Boolean);
    const rowList = h("div", { class: "invoice-detail-rows" });
    const suggestions = h("div", { class: "invoice-detail-suggestions" });
    let count = 0;
    let loaded = false;
    let changed = false;
    let saved = false;
    const valueOf = (candidate) => candidate?.value ?? "";
    // A save submitted the rows, but the stored ones have not arrived yet.
    let submitted = false;
    // Printed rows that are not in the list.
    let offered = 0;
    // Places of suggested rows that a person removed.
    let removed = [];
    const add = (values = {}, origins = {}, place = null, untouched = false) => {
      const key = ++count;
      const inputs = {};
      const rowSource = h("span", { class: "row-origin" });
      const paint = () => {
        // All cells of a row are usually from the same line, so the row shows where that is.
        const found = columns.map(([fieldName]) => origins[fieldName]).filter(Boolean);
        const origin = found.find((source) => source.evidence?.quote) || found.find((source) => source.kind !== "manual") || found[0];
        rowSource.replaceChildren(fieldSource(d, origin, `${rowLabel} ${key}`, sourceOrg));
      };
      const controls = Object.fromEntries(columns.map(([fieldName, label, kind]) => {
          const input = makeInput(`${label} ${key}`, kind, values[fieldName] ?? "", () => {
            changed = true;
            row.untouched = false;
            origins[fieldName] = { kind: "manual" };
            paint();
            rememberDraft();
          });
          inputs[fieldName] = input;
          return [fieldName, field(label, h("div", {}, input))];
      }));
      const grid = h("div", { class: "grid2" }, ...visible().map(([fieldName]) => controls[fieldName]));
      const card = h("fieldset", { class: "invoice-detail-row" }, h("legend", {}, `${rowLabel} ${key}`), rowSource, grid,
        h("button", { type: "button", class: "btn sm", "aria-label": tr`Remove ${rowLabel} ${key}`, onclick: () => {
          row.drop();
          if (row.place) removed.push({ place: row.place });
          changed = true;
          rememberDraft();
        } }, tr("Remove")));
      const row = { inputs, origins, controls, grid, place, untouched, paint, drop() { card.remove?.(); rows.delete(key); } };
      paint();
      rows.set(key, row);
      rowList.append(card);
    };
    const addCandidate = (row, place, untouched) => add(Object.fromEntries(
      Object.entries(row).map(([fieldName, candidate]) => [fieldName, valueOf(candidate)])),
      Object.fromEntries(Object.entries(row).map(([fieldName, candidate]) => [fieldName, invoiceCandidateSource(candidate)])), place, untouched);
    const showCandidate = (row, candidate, place) => {
      row.place = place;
      for (const [fieldName] of columns) {
        const value = valueOf(candidate[fieldName]);
        if (row.inputs[fieldName].value !== value) row.inputs[fieldName].value = value;
        if (candidate[fieldName]) row.origins[fieldName] = invoiceCandidateSource(candidate[fieldName]);
        else delete row.origins[fieldName];
      }
      row.paint();
    };
    // Where the analysis printed a row and what it printed there, with and without the service dates.
    const placeOf = (candidate, index) => {
      const printed = (names) => JSON.stringify(names.map(([fieldName]) => valueOf(candidate[fieldName])));
      return { index, exact: printed(columns), key: printed(columns.filter(([fieldName]) => !["service_start", "service_end"].includes(fieldName))), identity: valueOf(candidate[{ items: "description", tax_breakdown: "rate", accounts: "iban" }[name]]) };
    };
    // Rows were saved, but a person has changed the group since. Unchanged cells get their saved sources.
    const keepSaved = (stored) => {
      const current = [...rows.values()];
      const same = (row, values, fieldName) => row.inputs[fieldName].value.trim() === (values[fieldName] ?? "");
      const left = new Set(stored.keys());
      current.forEach((row, position) => {
        row.untouched = false;
        const index = current.length === stored.length ? position
          : [...left].find((index) => columns.every(([fieldName]) => same(row, stored[index], fieldName)));
        if (index === undefined) return;
        left.delete(index);
        for (const [fieldName] of columns) {
          if (same(row, stored[index], fieldName)) row.origins[fieldName] = savedSources[`${name}.${index}.${fieldName}`];
        }
      });
    };
    // An untouched row follows the latest analysis. A person decided about every other row.
    const refreshRows = (candidates) => {
      const places = candidates.map(placeOf);
      const current = [...rows.values()];
      if (d.status === "pending" && !saved && !changed) {
        candidates.forEach((candidate, index) => current[index]
          ? showCandidate(current[index], candidate, places[index]) : addCandidate(candidate, places[index], true));
        for (const row of current.slice(candidates.length)) row.drop();
        return;
      }
      // Edited and removed rows claim their candidates too, so that no other row turns into them.
      const entries = [...current.filter((row) => row.place), ...removed];
      const free = new Set(places);
      const found = new Map();
      const claim = (entry, place) => {
        free.delete(place);
        found.set(entry, place);
      };
      // First rows that are printed as before, then rows with other dates. Equal rows keep their order, and
      // another number of them has no clear match. Another reading can also correct an amount. Then
      // the description, tax rate or IBAN still tells the row, unless several rows share it.
      for (const [part, most] of [["exact", Infinity], ["key", Infinity], ["identity", 1]]) {
        const open = entries.filter((entry) => !found.has(entry) && entry.place[part]).sort((a, b) => a.place.index - b.place.index);
        for (const value of new Set(open.map((entry) => entry.place[part]))) {
          const waiting = open.filter((entry) => entry.place[part] === value);
          const matches = [...free].filter((place) => place[part] === value);
          if (waiting.length === matches.length && matches.length <= most) waiting.forEach((entry, index) => claim(entry, matches[index]));
        }
      }
      for (const entry of entries) entry.place = found.get(entry) ?? entry.place;
      for (const row of current) {
        const candidate = found.has(row) ? candidates[row.place.index] : null;
        if (row.untouched && candidate) {
          showCandidate(row, candidate, row.place);
          continue;
        }
        // The values stay, but their evidence can be out of date. Saved sources have none. A row without
        // a clear match is not dropped, because nobody would notice. The new rows are offered below.
        for (const [fieldName, source] of Object.entries(row.origins)) {
          if (!source?.evidence) continue;
          const printed = candidate?.[fieldName];
          row.origins[fieldName] = printed && printed.value === row.inputs[fieldName].value ? invoiceCandidateSource(printed) : { kind: "manual" };
        }
        row.paint();
      }
    };
    const addButton = h("button", { type: "button", class: "btn sm", disabled: true, onclick: () => {
      changed = true;
      add();
      rememberDraft();
    } }, tr`Add ${midSentence(rowLabel)}`);
    const section = h("section", { class: "invoice-detail-group" }, h("h4", {}, title), rowList, suggestions, addButton);
    return {
      offered: () => offered,
      name, section, path: groupPath,
      refreshLayout() {
        const columns = visible();
        section.hidden = columns.length === 0;
        for (const { grid, controls } of rows.values()) {
          grid.replaceChildren(...columns.map(([key]) => controls[key]));
        }
      },
      receive(stored, candidates = [], analyzing = false) {
        const allColumns = columns;
        const visibleColumns = visible();
        candidates = candidates.map((row) => Object.fromEntries(visibleColumns
          .filter(([key]) => row[key]).map(([key]) => [key, row[key]]))).filter((row) => Object.keys(row).length);
        const addStored = (row, index, sources, { place, untouched } = {}) => add(row, Object.fromEntries(allColumns.map(([key]) =>
          [key, sources[`${name}.${index}.${key}`]])), place, untouched);
        if (!loaded) {
          loaded = true;
          addButton.disabled = false;
          if (Object.hasOwn(draft || {}, name)) {
            changed = true;
            draft[name].forEach((row, index) => addStored(row, index, draftSources, draft.suggested[name].rows[index]));
            removed = draft.suggested[name].removed.map((entry) => ({ ...entry }));
          }
        }
        if (Array.isArray(stored)) submitted = false;
        if (Array.isArray(stored) && !saved) {
          // Also after a save from this editor. Saved rows no longer follow the analysis.
          saved = true;
          if (changed) keepSaved(stored);
          else {
            for (const row of [...rows.values()]) row.drop();
            stored.forEach((row, index) => addStored(row, index, savedSources));
          }
        }
        // Until a running analysis has a result, the rows that are already there stay as they are.
        if (!submitted && (!analyzing || !rows.size)) refreshRows(candidates);
        const signature = (read) => JSON.stringify(visibleColumns.map(([fieldName]) => read(fieldName)));
        const printed = new Map();
        for (const row of candidates) {
          const key = signature((fieldName) => valueOf(row[fieldName]));
          printed.set(key, printed.has(key) ? null : row);
        }
        const represented = new Set();
        for (const { inputs } of rows.values()) {
          const match = printed.get(signature((fieldName) => inputs[fieldName].value));
          if (match) represented.add(match);
        }
        suggestions.replaceChildren();
        offered = 0;
        candidates.forEach((row, index) => {
          if (represented.has(row)) return;
          const entries = visibleColumns.filter(([fieldName]) => row[fieldName]?.value);
          if (!entries.length) return;
          offered += 1;
          const values = entries.map(([fieldName]) => row[fieldName].value);
          const [, firstLabel] = entries[0];
          const first = row[entries[0][0]];
          const button = h("button", { type: "button", class: "btn sm", onclick: () => {
            addCandidate(row, placeOf(row, index));
            changed = true;
            button.disabled = true;
            offered -= 1;
            rememberDraft();
          } }, `${row[entries[0][0]].e_invoice ? tr("Add e-invoice row") : entries.every(([key]) => row[key].ocr) ? tr("Add OCR row") : tr("Add printed row")} · ${values.join(" · ")}`);
          suggestions.append(h("div", { class: "invoice-source" }, button, fieldSource(d, candidatePlace(first), firstLabel, sourceOrg)));
        });
      },
      hasChanges: () => changed || (!saved && rows.size > 0),
      submit(state) { submitted = state && (changed || (!saved && rows.size > 0)); },
      // An untouched group is not part of a draft, because a later analysis can change it.
      edited: () => changed,
      suggested: () => ({ rows: [...rows.values()].map(({ place, untouched }) => ({ place, untouched })), removed: removed.map((entry) => ({ ...entry })) }),
      sources: () => [...rows.values()].flatMap(({ inputs, origins }, index) =>
        Object.keys(inputs).map((field) => [`${name}.${index}.${field}`, origins[field] ?? null])),
      values: () => [...rows.values()].map(({ inputs }) => Object.fromEntries(
        Object.entries(inputs).map(([fieldName, input]) => [fieldName, input.value.trim() || null]))),
    };
  };
  const items = group("items", tr("Line items"), tr("Line item"), [
    ["description", tr("Description"), "multiline"], ["quantity", tr("Quantity"), "decimal"],
    ["unit_price", tr("Unit price"), "decimal"], ["amount", tr("Line amount"), "decimal"],
    ["tax_rate", tr("Tax rate (%)"), "decimal"], ["tax_amount", tr("Tax amount"), "decimal"],
    ["service_start", tr("Service from"), "date"], ["service_end", tr("Service through"), "date"],
  ]);
  const tax = group("tax_breakdown", tr("Tax breakdown"), tr("Tax rate"), [
    ["rate", tr("Rate (%)"), "decimal"], ["taxable_amount", tr("Taxable base"), "decimal"], ["tax_amount", tr("Tax amount"), "decimal"],
  ]);
  const accounts = group("accounts", tr("Printed payment accounts"), tr("Account"), [
    ["bank_name", tr("Bank name")], ["payment_method", tr("Payment method")], ["payee", tr("Payee")], ["iban", "IBAN"],
    ["bic", "BIC"], ["reference", tr("Payment reference")], ["remittance", tr("Remittance")],
  ]);
  const groups = [items, tax, accounts];
  scalar("due_date", tr("Due date"), "date");
  scalar("payment_terms", tr("Payment terms"));
  scalar("service_start", tr("Service from"), "date");
  scalar("service_end", tr("Service through"), "date");
  scalar("credited_invoice", tr("Credited invoice number"));
  scalar("payment_method", tr("How it is paid"), "method");
  scalar("discount", tr("Cash discount (% or amount)"));
  scalar("discount_date", tr("Cash discount until"), "date");
  scalar("po_number", tr("Purchase order number"));
  scalar("project", tr("Project"));
  scalar("recipient_name", tr("Recipient name"));
  scalar("attention", tr("Attention"));
  scalar("billing_address", tr("Billing address"), "multiline");
  scalar("subtotal", tr("Subtotal"), "decimal");
  scalar("outstanding_balance", tr("Outstanding balance"), "decimal");
  // The review has one place for each kind of field. A template chooses the fields and their order there.
  const MAIN = ["invoice_details.invoice_number", "invoice_details.issue_date", "invoice_details.due_date", "invoice_details.credited_invoice",
    "invoice_details.service_start", "invoice_details.service_end", "totals.total", "totals.currency"];
  const placeOf = (path) => MAIN.includes(path) ? "main" : ["payment_method", "discount", "discount_date"].some((name) => path === scalarPaths[name]) ? "payment" : { issuer: "vendor", recipient: "recipient", totals: "items" }[path.split(".")[0]] || "other";
  const reviewGrids = Object.fromEntries(["main", "payment", "items", "vendor", "recipient", "other"].map((place) => [place, h("div", { class: "grid2" })]));
  const parts = { ...reviewGrids, items: h("div", {}, items.section, tax.section, reviewGrids.items) };
  const refreshLayout = () => {
    const controls = { ...basicControls, ...scalarControls };
    const keys = (layout ? [...layout, ...[...shownAnyway].filter((key) => !layout.includes(key))]
      : [...MAIN, ...Object.keys(controls).filter((key) => !MAIN.includes(key))]).filter((key) => controls[key]);
    for (const [place, grid] of Object.entries(reviewGrids)) {
      const nodes = keys.filter((key) => placeOf(key) === place).map((key) => controls[key]);
      if (place === "main") nodes.splice(1, 0, typeField);
      grid.hidden = !nodes.length;
      grid.replaceChildren(...nodes);
    }
    for (const group of groups) group.refreshLayout();
  };
  const fields = () => Object.entries(scalarInputs).filter(([name, input]) =>
    changedFields.has(name) || input.value !== (savedFields[name] ?? ""));
  // Fills in a suggestion until someone confirms or changes the field.
  const prefill = (name) => {
    const input = scalarInputs[name];
    const period = paired(name) && together(name).some((key) => changedFields.has(key));
    if (d.status !== "pending" || changedFields.has(name) || period || input.value !== (prefilled[name] ?? "")) return;
    const candidate = pointless(name) ? null : latest.candidate(name);
    // A later analysis can change or withdraw a suggestion that nobody confirmed.
    input.value = prefilled[name] = candidate?.value ?? "";
    if (candidate) selected[`fields.${name}`] = invoiceCandidateSource(candidate);
    else delete selected[`fields.${name}`];
  };
  refreshLayout();
  const showByType = () => {
    for (const name of OF_TYPE) scalarControls[scalarPaths[name]].hidden = pointless(name) && !scalarInputs[name].value;
  };
  return {
    accounts: accounts.section, parts,
    dueDate: () => scalarInputs.due_date.value,
    paymentMethod: () => scalarInputs.payment_method.value,
    payment: { input: scalarInputs.payment_method, label: scalarSources.payment_method.label, element: scalarControls[scalarPaths.payment_method] },
    show(keys) {
      const added = keys.filter((key) => !shownAnyway.has(key));
      for (const key of added) shownAnyway.add(key);
      if (layout && added.some((key) => !layout.includes(key))) refreshLayout();
    },
    /** How many values of a part of the review differ from what the document says. */
    differing: (part) => Object.keys(scalarInputs).filter((name) => placeOf(scalarPaths[name]) === part && (differs(name) || latest?.differing(name) && !scalarInputs[name].value)).length
      + (part === "items" ? items.offered() + tax.offered() : 0),
    summaries() {
      const value = (name) => scalarInputs[name].value.trim();
      const rates = tax.values();
      return {
        items: [items.values().length && trn(items.values().length, "{0} item", "{0} items", items.values().length), rates.length === 1 && rates[0].tax_amount ? tr`${rates[0].tax_amount} tax` : rates.length && trn(rates.length, "{0} tax rate", "{0} tax rates", rates.length),
          value("outstanding_balance") && tr`${value("outstanding_balance")} outstanding`].filter(Boolean).join(", "),
        recipient: value("recipient_name") || value("attention") || value("billing_address"),
        other: [value("po_number"), value("payment_terms"), value("project")].filter(Boolean).join(", "),
      };
    },
    creditNote(value) {
      isCreditNote = value;
      for (const name of OF_TYPE) {
        if (!latest || Object.hasOwn(latest.saved, name)) continue;
        prefill(name);
        scalarSources[name].paint();
      }
      drawUsualPayment();
      showByType();
    },
    receive(data, org) {
      sourceOrg = org;
      savedSources = data.invoice_field_sources || {};
      layout = data.template ? [...data.template, ...ownPaths, "items.service_start", "items.service_end"] : null;
      const key = JSON.stringify(layout);
      if (layoutKey !== key) {
        layoutKey = key;
        refreshLayout();
      }
      const saved = data.invoice_details || {};
      const candidates = data.invoice_detail_suggestions?.details || {};
      latest = { saved: saved.fields || {}, usual: data.usual_payment, reading: Boolean(data.invoice_text_pending || data.text_pending),
        candidate: (name) => layout && !layout.includes(scalarPaths[name]) ? null : candidates.fields?.[name],
        differing: (name) => layout && !layout.includes(scalarPaths[name]) ? null : data.differing_places?.[`fields.${name}`] };
      for (const [name, input] of Object.entries(scalarInputs)) {
        const { paint } = scalarSources[name];
        const candidate = latest.candidate(name);
        if (!changedFields.has(name)) {
          if (Object.hasOwn(saved.fields || {}, name)) {
            savedFields[name] = saved.fields[name];
            input.value = savedFields[name] ?? "";
          } else {
            prefill(name);
          }
        }
        const source = selected[`fields.${name}`];
        if (paired(name) && changedFields.has(name) && source && source.kind !== "manual") {
          // Its evidence can be out of date after a new analysis, but the person kept the date.
          selected[`fields.${name}`] = candidate?.value === input.value ? invoiceCandidateSource(candidate) : { kind: "manual" };
        }
        paint();
      }
      if (data.invoice_detail_suggestions?.unclear_discount && !isCreditNote && !scalarInputs.discount.value) {
        scalarSources.discount.suggestions.replaceChildren(h("span", { class: "suggestion" }, tr("The invoice mentions a cash discount that is not clear. Enter it if you want to use it.")));
      }
      if (data.invoice_detail_suggestions?.several_periods) {
        scalarSources.service_start.suggestions.replaceChildren(h("span", { class: "suggestion" }, tr("The invoice prints several service periods. Check which one applies, or enter them in the line items.")));
      }
      showByType();
      // Meanwhile, the suggestions can come from the PDF text alone.
      const analyzing = data.invoice_text_pending || ["queued", "processing"].includes(data.status);
      for (const group of groups) group.receive(saved[group.name], candidates[group.name], analyzing);
    },
    // Submitted rows stay as they are until the stored ones arrive, or until the save fails.
    submit(state) { for (const group of groups) group.submit(state); },
    hasChanges: () => fields().length > 0 || groups.some((group) => group.hasChanges()),
    sourcePatch(forSave = true) {
      const entries = [...Object.entries(selected),
        ...groups.filter((group) => forSave ? group.hasChanges() : group.edited()).flatMap((group) => group.sources())];
      return Object.fromEntries(entries.map(([path, source]) => [path, forSave ? invoiceSourcePatch(source) : source]));
    },
    // A draft leaves out suggestions that nobody touched, because a later analysis can change them.
    patch(forSave = true) {
      const patch = {};
      const edited = fields().filter(([name, input]) => forSave || changedFields.has(name) || input.value !== (prefilled[name] ?? ""));
      // A choice that stays empty is a decision too, so a default that the vendor gets later must not fill it in.
      const open = forSave && d.status === "pending" && d.vendor_id && latest && !latest.reading && !pointless("payment_method")
        && !scalarInputs.payment_method.value && !Object.hasOwn(latest.saved, "payment_method");
      if (open && !edited.some(([name]) => name === "payment_method")) edited.push(["payment_method", scalarInputs.payment_method]);
      if (edited.length) patch.fields = Object.fromEntries(edited.map(([name, input]) => [name, input.value.trim() || null]));
      for (const group of groups) {
        if (forSave ? group.hasChanges() : group.edited()) patch[group.name] = group.values();
        if (!forSave) (patch.suggested ??= {})[group.name] = group.suggested();
      }
      return patch;
    },
  };
}

const EXPORT_FAILURES = {
  invalid_configuration: [tr("Settings need a change"), tr("Correct them, then export again.")],
  authentication_failed: [tr("Sign-in failed"), tr("Check the saved credentials, then export again.")],
  rate_limited: [tr("Too many requests"), tr("Wait a few minutes, then export again.")],
  service_unavailable: [tr("Service unavailable"), tr("Check that the service is reachable, or export again later.")],
  temporary_failure: [tr("Temporary failure"), tr("Export again later.")],
  permanent_failure: [tr("Rejected"), tr("Exporting again without a change will probably fail too.")],
  partial_delivery: [tr("Possibly delivered"), tr("Check the recipient before you send it again. BillCraft does not send it again automatically.")],
};

// What a failed export means and where to fix it. Exporters may not say why they failed.
function exportNextStep(dest, e) {
  if (e.status === "completed") return null;
  // Records that may exist from any earlier attempt, even if the latest one failed differently.
  const code = e.existing && !EXPORT_FAILURES[e.code] ? "partial_delivery" : e.code;
  const line = ([label, advice]) => h("div", {}, h("b", {}, label), ". ", advice);
  if (!EXPORT_FAILURES[code]) return null;
  let action = null;
  if (dest && can("admin") && ["invalid_configuration", "authentication_failed"].includes(e.code)) {
    const definition = exporterDefinitions().get(dest.exporter_id);
    const settings = () => h("button", { class: "btn sm", onclick: () => editDestination(dest) }, tr("Open destination settings"));
    const server = () => h("a", { class: "btn sm", href: "#/settings/server" }, tr("Open mail server settings"));
    if (!definition) action = h("a", { class: "btn sm", href: pluginSearchPath("exporter", dest.exporter_id) }, tr("Find exporter"));
    // Email signs in with the server's SMTP account, but the recipient is a destination setting.
    else if (definition.hostCapability?.kind === "mail") action = e.code === "authentication_failed" ? server() : [settings(), server()];
    else action = settings();
  }
  return h("div", {}, line(EXPORT_FAILURES[code]),
    e.existing && code !== "partial_delivery" ? line(EXPORT_FAILURES.partial_delivery) : null,
    e.existing?.length ? h("div", { style: "overflow-wrap:anywhere" }, `${e.existing.length === 1 ? tr("Existing record") : tr("Existing records")}: `, h("span", { class: "mono" }, e.existing.join(", "))) : null,
    action ? h("div", { class: "row", style: "margin-top:4px" }, action) : null);
}

function exportDialog(ids, destinationId = null) {
  // A destination by booking month receives whole months, not single invoices.
  const enabled = S.destinations.filter((d) => d.enabled && !d.booking);
  if (!enabled.length) return needsSettings(tr("Add an export destination first"), "#/settings/export");
  const s = sel(destinationId || "", [["", tr("All destinations")], ...enabled.map((d) => [d.id, d.name || d.type])]);
  modal(trn(ids.length, "Export {0} document", "Export {0} documents", ids.length), [field(tr("Send to"), s, tr("Explicit exports send documents again. Current tags and names are used; older exported files stay where they are."))],
    [{ label: tr("Export"), class: "primary", onclick: () => runInvoiceExport({ ids, destination_id: s.value || null }) }]);
}

// Validate without side effects. Confirmation acknowledges this precise report; execution checks again.
async function runInvoiceExport(request, confirmation = null) {
  if (!confirmation) {
    const report = await api("POST", "/api/documents/export-validation", request);
    if (report.validation_required || !report.eligible_ids?.length) { exportReport(report, request); return; }
  }
  const body = { ...request, confirmation };
  if (request.for_zip) {
    const response = await fetch(instancePath("/api/documents/zip"), {
      method: "POST", headers: { "Content-Type": "application/json", "X-Org": currentOrg }, body: JSON.stringify(body),
    });
    if (response.status === 409) { exportReport(await response.json(), request); return; }
    if (!response.ok) { const r = await response.json(); throw new Error(serverText(r.error) || tr("Could not create ZIP")); }
    const skipped = (response.headers.get("X-Billcraft-Skipped") || "").split(",").filter(Boolean);
    const url = URL.createObjectURL(await response.blob());
    h("a", { href: url, download: "invoices.zip" }).click();
    if (skipped.length) toast(trn(skipped.length, "{0} invoice was left out: the PDF file is missing", "{0} invoices were left out: the PDF file is missing", skipped.length), true);
    setTimeout(() => URL.revokeObjectURL(url), 60_000);
    return;
  }
  const report = await api("POST", "/api/documents/export", body);
  if (report.validation_required || !report.queued) { exportReport(report, request); return; }
  const unavailable = report.unavailable_destinations || [];
  toast([tr("Export started"), ...unavailable.map((d) => `${d.name || tr("Destination without a name")}: ${serverText(d.error)}`)].join(". "), unavailable.length > 0);
  setTimeout(async () => { await reload("docs", "destinations"); render(); }, 2500);
}

function exportReport(report, request) {
  const blocked = report.blocked || [], warnings = report.warnings || [], partial = report.partial || [];
  const others = report.eligible_without_partial || [];
  const line = (x) => h("li", {}, h("b", {}, x.vendor || tr("Unknown Vendor")), " ", x.invoice_id || fmtDate(x.date), h("span", { class: "muted" }, " · " + [x.groups.length ? tr`missing ${x.groups.join(", ")}` : null, serverText(x.reason)].filter(Boolean).join(". ")));
  const actions = [];
  if (report.eligible_ids?.length) actions.push({
    label: partial.length ? tr("Send again anyway") : blocked.length ? tr("Export eligible invoices") : tr("Export with warnings"), class: partial.length ? "danger" : "primary",
    onclick: () => runInvoiceExport(request, report.validation_token),
  });
  if (partial.length && others.length) actions.push({
    label: tr("Export the others"), class: "primary", onclick: () => runInvoiceExport({ ...request, skip_partial: true }),
  });
  if (blocked.length || warnings.length) actions.push({ label: tr("Open these invoices"), onclick: () => showExportScope([...blocked, ...warnings]) });
  const destinationName = (id) => { const d = S.destinations.find((x) => x.id === id); return d ? d.name || d.type : tr("Removed destination"); };
  modal(tr("Export check"), [
    partial.length ? [h("p", {}, trn(partial.length, "{0} earlier delivery may have arrived. Sending again can create a second record at the recipient:", "{0} earlier deliveries may have arrived. Sending again can create a second record at the recipient:", partial.length)),
      h("ul", {}, partial.map((x) => h("li", {}, h("b", {}, x.vendor || tr("Unknown Vendor")), " ", x.invoice_id || fmtDate(x.date),
        h("span", { class: "muted", style: "overflow-wrap:anywhere" }, ` · ${destinationName(x.destination_id)} · ${x.references?.length ? trn(x.references.length, "existing record {1}", "existing records {1}", x.references.length, x.references.join(", ")) : tr("no reference known")}`))))] : null,
    blocked.length ? [h("p", {}, trn(blocked.length, "{0} invoice is blocked until this is solved:", "{0} invoices are blocked until this is solved:", blocked.length)), h("ul", {}, blocked.map(line))] : null,
    warnings.length ? [h("p", {}, tr("Missing recommended tags (export is allowed):")), h("ul", {}, warnings.map(line))] : null,
    !report.eligible_ids?.length ? h("p", {}, tr("No eligible invoices to export.")) : h("p", {}, trn(report.eligible_ids.length, "{0} invoice can be exported. Nothing has been sent yet.", "{0} invoices can be exported. Nothing has been sent yet.", report.eligible_ids.length)),
  ], actions);
}

// Open the invoice list on the invoices an export check reported, ready to add the missing tags.
function showExportScope(entries) {
  const u = S.ui;
  const groups = new Map();
  for (const x of entries) (x.group_ids || []).forEach((id, i) => groups.set(id, { id, name: x.groups[i] }));
  u.scope = { ids: [...new Set(entries.map((x) => x.id))], groups: [...groups.values()] };
  u.selected = entries[0]?.id || null;
  goToInvoices({ search: "", period: "all", vendor: "", integration: "", tagFilter: [], tagMode: "all", missing: groups.size === 1 ? "group:" + [...groups.keys()][0] : "" });
}

// ---------- payment review ----------
const PAYMENT_FIELDS = { payee: tr("Payee"), iban: "IBAN", bic: "BIC / SWIFT", amount: tr("Amount to pay"), currency: tr("Payment currency"), reference: tr("Structured reference"), remittance: tr("Remittance text") };
const paymentDrafts = new Map();
function paymentPanel(d, receiveInvoiceSuggestions, section, automatic = false, slots = {}) {
  if (!section) {
    section = h("section", { class: "payment-review", "aria-label": tr("Payment details review") });
    section.append(h("h3", {}, tr("Payment")), h("p", { class: "muted small" }, tr("Loading payment evidence…")));
  }
  const sourceOrg = currentOrg;
  const key = `${sourceOrg}:${d.id}`;
  if (section.ocrRefreshTimer !== undefined) clearTimeout(section.ocrRefreshTimer);
  const refreshPanel = () => paymentPanel(d, receiveInvoiceSuggestions, section, false, slots);
  const reviewInUse = () => section.contains(document.activeElement) || document.querySelector("dialog[open]");
  const scheduleRefresh = () => { section.ocrRefreshTimer = setTimeout(refreshWhenIdle, 2500); };
  const refreshWhenIdle = () => {
    if (!section.isConnected || sourceOrg !== currentOrg) return;
    if (reviewInUse()) scheduleRefresh();
    else paymentPanel(d, receiveInvoiceSuggestions, section, true, slots);
  };
  section.paymentReady = api("GET", `/api/documents/${d.id}/payment`).then((data) => {
    if (sourceOrg !== currentOrg) return;
    if (automatic && reviewInUse()) { scheduleRefresh(); return; }
    if (receiveInvoiceSuggestions) {
      receiveInvoiceSuggestions(data, sourceOrg);
      if (d.status === "pending" && (data.invoice_text_pending || data.text_pending || ["queued", "processing"].includes(data.status))) {
        scheduleRefresh();
      }
    }
    let draft = paymentDrafts.get(key);
    if (!draft) {
      draft = { revision: data.review.revision, fields: { ...data.review.fields }, changes: {}, adoptions: {}, adoptedSources: {}, changedAt: {}, version: 0, busy: false, savedReview: data.review };
      paymentDrafts.set(key, draft);
    }
    if (data.review.revision < draft.savedReview.revision) data.review = draft.savedReview;
    else draft.savedReview = data.review;
    // Notices are at the top of the form and the course of the reading is in a part of its own.
    const evidenceNodes = [], notices = [], readings = [];
    if (draft.revision !== data.review.revision) {
      if (!Object.keys(draft.changes).length && !draft.busy) {
        draft.revision = data.review.revision; draft.fields = { ...data.review.fields };
      } else {
        notices.push(h("p", { class: "notice" }, tr("Another save changed these payment values. Compare the latest saved values below with your retained draft before saving.")),
          h("dl", {}, Object.entries(PAYMENT_FIELDS).map(([fieldName, label]) => [h("dt", {}, label), h("dd", {}, data.review.fields[fieldName] ?? tr("Blank"))])),
          h("button", { class: "btn sm", onclick: () => { draft.revision = data.review.revision; draft.fields = { ...data.review.fields, ...draft.changes }; refreshPanel(); } }, tr("Keep draft against this revision")));
      }
    }
    const classifications = { ordinary_invoice: tr("Invoice — no printed slip detected"), attached_slip: tr("Invoice with attached payment slip"), standalone_slip: tr("Standalone payment slip"), uncertain: tr("Document type needs review") };
    if (data.analysis) readings.push(h("p", {}, classifications[data.analysis.classification] || tr("Document type needs review")));
    const statuses = { disabled: tr("Hosted OCR is off. BillCraft can still read printed details and QR codes locally."), unavailable: tr("Hosted OCR credentials are missing. BillCraft can still read printed details and QR codes locally."), plugin_missing: tr("The plugin for hosted OCR is not installed. The analysis waits until you install it under Settings → Plugins."), setup_needed: tr("The provider for hosted OCR needs your attention. The analysis waits until its settings and key are complete under Settings → Plugins."), not_analyzed: tr("This document has not been analyzed for payment details."), queued: tr("Payment analysis queued. Refresh to check progress."), processing: tr("Reading payment details. Refresh to check progress."), failed: tr("Payment analysis failed. Your saved values are preserved.") };
    if (statuses[data.status]) (["queued", "processing", "failed", "plugin_missing", "setup_needed"].includes(data.status) ? notices : readings).push(h("p", { class: "muted small", role: "status" }, statuses[data.status]));
    if (data.error) notices.push(h("p", { class: "notice" }, serverText(data.error)));
    if (data.e_invoice) (data.e_invoice.error || data.e_invoice.matches === false ? notices : readings).push(eInvoiceNote(data.e_invoice));
    // They ask for the choice how the invoice is paid, so they go away with it.
    const collected = [];
    for (const evidence of data.invoice_detail_suggestions?.collection_notices || []) {
      collected.push(h("div", { class: "notice" },
        h("p", {}, tr("The invoice mentions direct debit or an earlier payment. Choose under Payment how it is paid.")),
        h("div", { class: "invoice-source" }, h("span", {}, evidence.quote),
          h("button", { "data-reads": true, type: "button", class: "btn sm", onclick: () => paymentSource(d, evidence, sourceOrg) },
            tr`Page ${evidence.page}`))));
    }
    notices.push(...collected);
    if (data.source_stale) notices.push(h("p", { class: "notice" }, tr("Saved values refer to earlier evidence. They have been preserved; review the new sources before replacing them.")));
    const actions = h("div", { class: "row" });
    const refresh = h("button", { "data-reads": true, class: "btn sm", onclick: refreshPanel }, tr("Refresh evidence"));
    actions.append(refresh);
    if (!["queued", "processing", "plugin_missing", "setup_needed"].includes(data.status)) actions.append(h("button", { class: "btn sm", onclick: async (event) => {
      const button = event.currentTarget; button.disabled = true;
      try { await api("POST", `/api/documents/${d.id}/payment/analyze`, {}); refreshPanel(); } catch (error) { fail(error); button.disabled = false; }
    } }, data.analysis ? tr("Analyze again") : tr("Analyze payment details")));
    readings.push(actions);
    const inputs = {};
    // Shows the payment details of the Inbox as they are now.
    let summary = null;
    const code = paymentCode(d);
    const changed = () => { summary?.draw(); code.update(Object.keys(draft.changes).length > 0); };
    const indicators = {};
    const alternatives = {};
    const currentAdoption = (fieldName) => {
      if (Object.hasOwn(draft.changes, fieldName)) return draft.adoptions[fieldName];
      const saved = draft.savedReview.sources?.[fieldName];
      const source = draft.savedReview.source_kinds?.[fieldName];
      return saved && source ? { instruction_id: saved.id, source } : null;
    };
    const currentSource = (fieldName) => {
      if (Object.hasOwn(draft.changes, fieldName)) {
        return draft.adoptedSources[fieldName] || { kind: "manual" };
      }
      const saved = draft.savedReview.sources?.[fieldName];
      const kind = draft.savedReview.source_kinds?.[fieldName];
      if (saved && kind) {
        const code = kind === "qr" ? saved.qr_code : null;
        const printedOcr = saved.printed_ocr || data.analysis?.instructions.some((instruction) =>
          instruction.id === saved.id && instruction.printed_ocr);
        return { kind: kind === "qr" ? "qr" : printedOcr ? "ocr" : null,
          evidence: saved[kind]?.[fieldName]?.evidence || code?.evidence || saved.evidence,
          payload: code?.payload_base64 };
      }
      if (draft.savedReview.manual_fields?.includes(fieldName)) return { kind: "manual" };
      return null;
    };
    const paintSource = (fieldName) => {
      indicators[fieldName].replaceChildren(fieldSource(d, currentSource(fieldName), PAYMENT_FIELDS[fieldName], sourceOrg, tr("Payment source")));
      const selected = currentAdoption(fieldName);
      for (const { marker, instructionId, source } of alternatives[fieldName] || []) {
        marker.textContent = selected?.instruction_id === instructionId && selected.source === source ? tr("Selected") : "";
      }
    };
    const userRows = Object.entries(PAYMENT_FIELDS).map(([fieldName, label]) => {
      const input = inp(draft.fields[fieldName] ?? "", { "aria-label": tr`Your ${label}`, maxlength: 512, oninput: () => {
        draft.fields[fieldName] = input.value; draft.changes[fieldName] = input.value.trim() ? input.value : null;
        draft.changedAt[fieldName] = ++draft.version;
        delete draft.adoptions[fieldName];
        delete draft.adoptedSources[fieldName];
        paintSource(fieldName);
        changed();
      } });
      inputs[fieldName] = input;
      indicators[fieldName] = h("div", { class: "invoice-source" });
      return field(label, h("div", { "data-field": `pay_${fieldName}` }, input, indicators[fieldName]));
    });
    const adopt = (fieldName, candidate, instruction, source) => {
      if (draft.busy || !candidate?.value || candidate.state !== "value") return;
      draft.fields[fieldName] = candidate.value;
      draft.changes[fieldName] = candidate.value;
      draft.adoptions[fieldName] = { instruction_id: instruction.id, source };
      draft.adoptedSources[fieldName] = {
        kind: source === "qr" ? "qr" : instruction.printed_ocr ? "ocr" : null,
        evidence: candidate.evidence,
        payload: source === "qr" ? instruction.qr_code?.payload_base64 : null,
      };
      draft.changedAt[fieldName] = ++draft.version;
      inputs[fieldName].value = candidate.value;
      paintSource(fieldName);
      changed();
    };
    const evidenceCell = (fieldName, candidate, source, instruction) => {
      const state = candidate?.state || "absent";
      const labels = { blank: tr("Blank"), absent: tr("Not printed"), unreadable: tr("Unreadable"), unsupported: tr("Missing evidence"), invalid: tr("Invalid — check source") };
      const label = source === "qr" ? "QR" : instruction.printed_ocr ? "OCR" : null;
      const use = label ? tr`Use ${label}` : tr("Use printed");
      const canAdopt = state === "value" && candidate.value;
      const marker = canAdopt ? h("span", { class: "small payment-selection", "aria-live": "polite" }) : null;
      if (marker) (alternatives[fieldName] ??= []).push({ marker, instructionId: instruction.id, source });
      return h("td", {}, h("div", {}, state === "value" ? candidate.raw : labels[state] || tr("Unavailable")),
        state === "invalid" && candidate.raw ? h("div", {}, candidate.raw) : null,
        candidate?.evidence?.quote ? h("div", { class: "muted small payment-quote" }, candidate.evidence.quote) : null,
        candidate?.evidence ? h("button", { "data-reads": true, class: "btn sm", onclick: () =>
          paymentSource(d, candidate.evidence, sourceOrg) }, tr`Page ${candidate.evidence.page}`) : null,
        canAdopt ? h("button", { type: "button", class: "btn sm", "aria-label": tr`${use} ${PAYMENT_FIELDS[fieldName]}`,
          onclick: () => adopt(fieldName, candidate, instruction, source) }, use) : null, marker);
    };
    const qrLabels = { epc: tr("EPC payment QR"), swiss: tr("Swiss QR-bill"), unrelated: tr("Unrelated QR code"), unsupported: tr("Unsupported payment QR code"), invalid: tr("Invalid payment QR code"), unreadable: tr("Unreadable QR code"), notification: tr("Swiss QR-bill notification only") };
    for (const instruction of data.analysis?.instructions || []) {
      const code = instruction.qr_code;
      if (code) {
        const payload = code.payload_base64;
        const page = code.evidence.page;
        evidenceNodes.push(h("div", { class: "row" }, h("span", {}, qrLabels[code.status]),
          h("button", { "data-reads": true, class: "btn sm", onclick: () => paymentSource(d, code.evidence, sourceOrg, payload) },
            payload == null ? tr`Page ${page}` : tr`Inspect QR · page ${page}`)));
        if (!Object.keys(instruction.qr).length) continue;
      }
      const samePage = Object.keys(instruction.printed).length && Object.keys(instruction.qr).length;
      const rows = Object.entries(PAYMENT_FIELDS).map(([fieldName, label]) => {
        const comparison = data.comparisons?.[instruction.id]?.[fieldName] || "unavailable";
        const status = { agreement: tr("Same value"), conflict: tr("Different values"), printed_only: tr("Printed evidence only"), qr_only: tr("QR evidence only"), unavailable: tr("No comparable values") }[comparison];
        return h("tr", { class: comparison === "conflict" ? "payment-conflict" : "" }, h("th", { scope: "row" }, label, h("div", { class: "small" }, status)),
          evidenceCell(fieldName, instruction.printed[fieldName], "printed", instruction), evidenceCell(fieldName, instruction.qr[fieldName], "qr", instruction));
      });
      evidenceNodes.push(h("div", { class: "row" }, h("b", {}, instruction.invoice_text ? tr`Printed on invoice · page ${instruction.evidence.page}` : tr`Source page ${instruction.evidence.page}`), h("button", { "data-reads": true, class: "btn sm", onclick: () => paymentSource(d, instruction.evidence, sourceOrg) }, tr("View source"))),
        samePage ? h("p", { class: "notice small" }, instruction.invoice_text
          ? tr("Unverified same-page comparison. Check that the QR and printed bank details refer to the same payment.")
          : tr("Unverified same-page comparison. Check whether the QR belongs to this slip before using either source.")) : null,
        h("div", { class: "payment-table-scroll", tabindex: 0, "aria-label": tr("Printed and QR payment comparison") }, h("table", { class: "payment-table" }, h("thead", {}, h("tr", {}, h("th", { scope: "col" }, tr("Field")), h("th", { scope: "col" }, tr("Printed")), h("th", { scope: "col" }, tr("Decoded QR")))), h("tbody", {}, rows))));
      for (const warning of instruction.warnings || []) evidenceNodes.push(h("p", { class: "notice small" }, serverText(warning)));
    }
    for (const warning of data.analysis?.warnings || []) readings.push(h("p", { class: "notice small" }, serverText(warning)));
    for (const [fieldName, source] of Object.entries(data.review.sources || {})) {
      const kind = data.review.source_kinds?.[fieldName] || "printed";
      const candidate = source[kind]?.[fieldName];
      const code = kind === "qr" ? source.qr_code : null;
      const evidence = candidate?.evidence || code?.evidence || source.evidence;
      evidenceNodes.push(h("p", { class: "muted small" }, kind === "qr" ? tr`Saved QR value for ${PAYMENT_FIELDS[fieldName]}: ${candidate?.raw || ""}` : tr`Saved printed value for ${PAYMENT_FIELDS[fieldName]}: ${candidate?.raw || ""}`, candidate?.evidence?.quote ? ` · ${candidate.evidence.quote}` : ""),
        h("button", { "data-reads": true, class: "btn sm", onclick: () => paymentSource(d, evidence, sourceOrg, code?.payload_base64) }, tr`Saved ${PAYMENT_FIELDS[fieldName]} evidence · page ${evidence.page}`));
    }
    if (data.review.source) evidenceNodes.push(h("button", { "data-reads": true, class: "btn sm", onclick: () => paymentSource(d, data.review.source.evidence, sourceOrg) }, tr("Saved source evidence")));
    Object.keys(inputs).forEach(paintSource);
    const saveStatus = h("p", { class: "muted small", role: "status" });
    const savePayment = async () => {
      if (draft.busy) {
        toast(tr("BillCraft is still saving the payment details. Try again in a moment."), true);
        return false;
      }
      if (!Object.keys(draft.changes).length) return true;
      let saved = false;
      slots.picks?.saved();
      draft.busy = true; 
      Object.values(inputs).forEach((input) => { input.disabled = true; });
      try {
        const patch = { revision: draft.revision, fields: { ...draft.changes }, adoptions: { ...draft.adoptions } };
        const changedAt = { ...draft.changedAt };
        const review = await api("PATCH", `/api/documents/${d.id}/payment-review`, patch);
        draft.revision = review.revision;
        for (const fieldName of Object.keys(patch.fields)) {
          if (draft.changedAt[fieldName] === changedAt[fieldName]) { delete draft.changes[fieldName]; delete draft.adoptions[fieldName]; delete draft.adoptedSources[fieldName]; }
        }
        draft.savedReview = review;
        draft.fields = { ...review.fields, ...draft.changes };
        for (const [fieldName, input] of Object.entries(inputs)) {
          if (!Object.hasOwn(draft.changes, fieldName)) input.value = draft.fields[fieldName] ?? "";
          paintSource(fieldName);
        }
        saveStatus.textContent = tr("Payment details saved. Invoice and export status unchanged.");
        saved = true;
      } catch (error) {
        saveStatus.textContent = tr`${error.message}. Your draft is preserved. If another save changed the review, reopen it to compare before saving again.`;
        fail(error);
      } finally { draft.busy = false;  Object.values(inputs).forEach((input) => { input.disabled = false; }); }
      changed();
      return saved;
    };
    section.savePayment = savePayment;
    for (const [fieldName, input] of Object.entries(slots.picks && draft.fields ? inputs : {})) {
      if (fieldName === "currency") continue;
      slots.picks.add(`pay_${fieldName}`, {
        label: { payee: tr("Payee"), reference: tr("Payment reference"), remittance: tr("Payment text") }[fieldName] || PAYMENT_FIELDS[fieldName],
        kind: { amount: "amount", iban: "iban", bic: "bic" }[fieldName] || "text", positive: true, input,
        // An account that is offered but not confirmed yet is not in the input.
        value: () => input.value || summary?.offered(fieldName)?.candidate.value || "",
        evidence: () => placeOfSource(currentSource(fieldName)) ?? summary?.offered(fieldName)?.candidate.evidence ?? null,
        mark(evidence) {
          draft.adoptedSources[fieldName] = { kind: "manual", evidence };
          paintSource(fieldName);
          slots.picks.changed();
        },
        snapshot() {
          const parts = ["fields", "changes", "adoptions", "adoptedSources", "changedAt"];
          return parts.map((part) => [part, Object.hasOwn(draft[part], fieldName), draft[part][fieldName]]);
        },
        restore(before) {
          for (const [part, had, value] of before) {
            if (had) draft[part][fieldName] = value;
            else delete draft[part][fieldName];
          }
          input.value = draft.fields[fieldName] ?? "";
          paintSource(fieldName);
          changed();
        },
      });
    }
    summary = payTo({ d, data, draft, notices, collected, readings, evidenceNodes, userRows, inputs, saveStatus, code: code.element, adopt, savePayment, slots });
    section.drawSummary = summary.draw;
    section.replaceChildren(...summary.nodes);
    changed();
  }).catch((error) => { section.textContent = tr`Payment details unavailable: ${error.message}`; });
  return section;
}
/** What the document says about a payment, as one set of values. Without `reason`, all of them belong together. */
function paymentOffer(data, reviewed) {
  // A person may type 1.234,56, which the server accepts as well.
  const amountKey = (value) => {
    const compact = value.replace(/\s/g, "");
    return decimalKey(/,\d\d$/.test(compact) ? compact.replace(/\./g, "").replace(",", ".") : compact);
  };
  const key = (name, value) => name === "iban" || name === "bic" || name === "currency" ? value.replace(/\s/g, "").toUpperCase()
    : name === "amount" ? amountKey(value)
      : name === "payee" ? value.trim().replace(/\s+/g, " ").toLowerCase() : value.trim().replace(/\s+/g, " ");
  const same = (name, a, b) => key(name, a) === key(name, b);
  let unclear = false;
  let sources = [];
  for (const instruction of data.analysis?.instructions || []) {
    for (const source of ["printed", "qr"]) {
      const values = {};
      for (const [name, candidate] of Object.entries(instruction[source] || {})) {
        if (!Object.hasOwn(PAYMENT_FIELDS, name)) continue;
        if (candidate?.state === "value" && candidate.value) values[name] = { candidate, instruction, source };
        else if (["invalid", "unreadable", "unsupported"].includes(candidate?.state) && ["iban", "bic", "reference", "amount"].includes(name) && !Object.hasOwn(reviewed, name)) unclear = true;
      }
      if (Object.keys(values).length) sources.push(values);
    }
  }
  const different = new Set();
  // Values that a person decided about, and that the document shows differently.
  const deviations = Object.keys(reviewed).filter((name) => {
    const printed = sources.filter((values) => values[name]);
    return reviewed[name] && printed.length && !printed.some((values) => same(name, values[name].candidate.value, reviewed[name]));
  });
  // Only what is printed for the chosen account can complete it.
  if (Object.hasOwn(reviewed, "iban")) {
    sources = sources.filter((values) => reviewed.iban && values.iban && same("iban", values.iban.candidate.value, reviewed.iban));
  }
  // A decided amount or reference does not settle which account is right.
  const accounts = sources.filter((found) => found.iban);
  if (accounts.some((found) => !same("iban", found.iban.candidate.value, accounts[0].iban.candidate.value))) different.add("iban");
  // Two payments can go to the same account. What was decided tells which one this is.
  const identifying = ["amount", "reference"];
  for (const name of identifying) {
    if (!reviewed[name]) continue;
    const agrees = (found) => found[name] && same(name, found[name].candidate.value, reviewed[name]);
    if (sources.some(agrees)) sources = sources.filter((found) => !found[name] || agrees(found));
  }
  const values = {};
  for (const found of sources) {
    for (const [name, value] of Object.entries(found)) {
      if (!values[name]) values[name] = value;
      else if ((!Object.hasOwn(reviewed, name) || identifying.includes(name)) && !same(name, values[name].candidate.value, value.candidate.value)) different.add(name);
    }
  }
  // Two sets of values are only surely for the same payment if both have the account.
  const separate = sources.length > 1 && sources.some((found) => !found.iban)
    && !sources.some((whole) => sources.every((part) => Object.entries(part).every(([name, value]) => whole[name] && same(name, whole[name].candidate.value, value.candidate.value))));
  // Once the account is decided too, a decided value needs no more questions, but nothing else is offered.
  const names = [...different].filter((name) => !Object.hasOwn(reviewed, name) || !Object.hasOwn(reviewed, "iban")).map((name) => PAYMENT_FIELDS[name]).join(", ");
  const reason = names ? tr`The document has different values for ${names}. Choose the right ones under Edit.`
    : separate ? tr("The document has more than one set of payment details. Choose the right ones under Edit.")
      : unclear && !Object.hasOwn(reviewed, "iban") ? tr("Some payment details could not be read reliably. Check them under Edit.") : null;
  const open = Object.fromEntries(Object.entries(values).filter(([name]) => !Object.hasOwn(reviewed, name) && (name !== "currency" || (Object.hasOwn(reviewed, "amount") ? reviewed.amount : values.amount))));
  return { values: different.size || separate ? {} : open, reason, deviations };
}

/** A company name without its case, punctuation and legal form. */
const companyKey = (name) => name.toLowerCase().replace(/[^\p{L}\p{N}]+/gu, " ").trim()
  .replace(/( (gmbh|mbh|ag|kg|og|ohg|ug|se|e u|eu|co|ltd|limited|inc|llc|plc|haftungsbeschränkt|ges m b h|gesmbh|g m b h))+$/u, "");

/** The payment details of an invoice in the Inbox: one account to confirm, with everything else behind Edit. */
function payTo({ d, data, draft, notices, collected, readings, evidenceNodes, userRows, inputs, saveStatus, code, adopt, savePayment, slots }) {
  const head = h("div", { class: "pay-head" });
  const body = h("div", {});
  const view = h("div", { class: "pay-summary" }, head, slots.method?.element ?? "", body);
  const editLabel = h("summary", {});
  // The vendor is at the top of the form, so only somebody else who gets the money is worth a line.
  const vendor = S.vendors?.find((known) => known.id === d.vendor_id);
  const vendorNames = d.vendor_id ? [d.vendor, vendor?.name, ...(vendor?.other_names || [])].filter(Boolean).map(companyKey) : [];
  const draw = () => {
    const method = slots.method?.value();
    const settled = method === "direct_debit" || method === "paid";
    for (const notice of collected) notice.hidden = Boolean(method);
    editLabel.replaceChildren(settled ? tr("Bank details") : tr("Edit"));
    if (settled) {
      code.hidden = true;
      // A printed account can be the customer's own then, so it is not offered here.
      const due = slots.dueDate?.();
      const says = data.invoice_detail_suggestions?.details?.fields?.payment_method;
      head.replaceChildren(h("h3", {}, tr("Payment")));
      body.replaceChildren(h("p", { class: "muted small" }, method === "paid" ? tr("Nothing is left to pay.")
        : tr`The vendor collects the amount${due ? tr`, due on ${fmtDate(due)}` : ""}. You don't need to transfer anything.`),
        // The sentence that says so, because a wrong choice would leave the invoice open.
        ...(says?.value === method && !says.e_invoice && !says.vendor ? [h("p", { class: "small" }, tr`The invoice says: “${says.evidence.quote}”`)] : []));
      slots.picks?.changed();
      return;
    }
    const unsaved = Object.keys(draft.changes).length > 0;
    const { values, reason, deviations } = paymentOffer(data, draft.fields);
    const offered = Object.keys(values);
    const value = (name) => Object.hasOwn(draft.fields, name) ? draft.fields[name]?.trim() : values[name]?.candidate.value;
    for (const [name, input] of Object.entries(inputs)) input.setAttribute("placeholder", values[name]?.candidate.value ?? "");
    const spaced = (iban) => iban && iban.replace(/\s/g, "").replace(/(.{4})(?=.)/g, "$1 ");
    const amount = value("amount");
    // E-invoice data can name somebody else, who is only in the printed accounts.
    const inData = (data.invoice_detail_suggestions?.details?.accounts || []).find((account) =>
      account.payee?.value && account.iban?.value && account.iban.value.replace(/\s/g, "") === value("iban")?.replace(/\s/g, ""));
    const payee = value("payee") || (!Object.hasOwn(draft.fields, "payee") && vendorNames.length ? inData?.payee.value : null);
    const ownPayee = payee && vendorNames.includes(companyKey(payee));
    const rows = [[tr("Payee"), ownPayee ? null : payee, "payee"], ["IBAN", spaced(value("iban")), "iban"], ["BIC", value("bic"), "bic"],
      [tr("Reference"), value("reference"), "reference"], [value("reference") ? tr("Text") : tr("Reference"), value("remittance"), "remittance"],
      [tr("Amount"), amount && `${amount} ${value("currency") || ""}`.trim(), "amount"]].filter(([, shown]) => shown);
    // Nothing that a person typed is replaced, and nothing is confirmed that is not shown.
    const confirm = !unsaved && !reason && offered.length && value("iban") ? h("button", { type: "button", class: "btn sm", onclick: async (event) => {
      event.currentTarget.disabled = true;
      for (const [name, offer] of Object.entries(values)) adopt(name, offer.candidate, offer.instruction, offer.source);
      // A failed save keeps the draft and says why.
      await savePayment();
    } }, tr("Confirm account")) : null;
    const state = confirm ?? (unsaved ? h("span", { class: "small muted" }, !reason && offered.length && value("iban") && !Object.hasOwn(draft.fields, "iban") ? tr("Save, then confirm the account") : tr("Not saved yet"))
      : draft.fields.iban ? h("span", { class: "small pay-confirmed" }, tr("Confirmed")) : null);
    // The button already says what is missing for a code, and the code follows the saved choice.
    const savedMethod = data.invoice_details?.fields?.payment_method;
    code.hidden = Boolean(confirm || (savedMethod && savedMethod !== method));
    const place = Object.values(values).find((offer) => offer.candidate.evidence)?.candidate.evidence;
    head.replaceChildren(h("h3", {}, tr("Payment")), ...(state ? [state] : []));
    body.replaceChildren(...[
      reason ? h("p", { class: "notice small" }, reason) : null,
      deviations.length ? h("p", { class: "notice small" }, tr`The document shows something else for ${deviations.map((name) => PAYMENT_FIELDS[name]).join(", ")}. Compare the values under Edit.`) : null,
      rows.length ? h("dl", { class: "pay-rows" }, rows.map(([label, shown, name]) => [h("dt", {}, label), h("dd", { "data-field": `pay_${name}` }, shown,
        name === "payee" && vendorNames.length ? h("div", { class: "pay-other" }, tr("Not the vendor. Check why before you pay.")) : null)])) : null,
      !value("iban") && !reason ? h("p", { class: "muted small" }, Object.hasOwn(draft.fields, "iban") ? tr("The account is left empty.") : tr("No bank account found.")) : null,
      h("div", { class: "pay-foot" }, value("iban") && !amount ? h("span", { class: "muted small" }, tr("No separate amount to transfer is printed.")) : null, place ? h("button", { "data-reads": true, type: "button", class: "source-link", "aria-label": tr`Source for the bank details, page ${place.page}`, onclick: () => paymentSource(d, place) }, tr`Page ${place.page}`) : null),
    ].filter(Boolean));
    slots.picks?.changed();
  };
  draw();
  const offered = (name) => Object.hasOwn(draft.fields, name) ? null : paymentOffer(data, draft.fields).values[name];
  const readingNodes = readings.filter(Boolean);
  const noticeNodes = notices.filter(Boolean);
  slots.notices?.replaceChildren(...noticeNodes);
  slots.reading?.replaceChildren(...readingNodes);
  const warnings = (data.analysis?.warnings || []).length;
  slots.summary?.(data.e_invoice && !data.e_invoice.error ? tr("E-invoice data") : data.analysis || !data.invoice_text_pending ? tr("PDF text") : tr("Waiting for the PDF text"),
    warnings ? trn(warnings, "{0} warning", "{0} warnings", warnings) : null);
  return { draw, offered, nodes: [view, code, ...(slots.notices ? [] : noticeNodes),
    reviewPart(`${currentOrg}:${d.id}:pay`, { class: "pay-edit" }, editLabel,
      h("div", { class: "grid2" }, userRows), saveStatus,
      evidenceNodes.length ? [h("h4", {}, tr("What the document says")), ...evidenceNodes] : null,
      ...(slots.reading ? [] : readingNodes), slots.accounts)] };
}

/** The last answer about the QR code of each invoice, so that a redrawn page keeps its height until the next one is here. */
const paymentCodes = new Map();

/** The QR code to pay an invoice with a banking app, or why there is none. It only has saved values. */
function paymentCode(d) {
  const org = currentOrg, key = `${org}:${d.id}`;
  const element = h("div", { class: "pay-code small", role: "status" });
  let latest = 0;
  const load = () => api("GET", `/api/documents/${encodeURIComponent(d.id)}/payment-code`);
  const show = (found) => element.replaceChildren(found.problems.length
    ? h("span", { class: "muted" }, tr`No QR code to pay: ${found.problems.map(serverText).join(" ")}`)
    : h("button", { "data-reads": true, type: "button", class: "btn sm", onclick: async (event) => {
      const button = event.currentTarget;
      const request = ++latest;
      const current = () => request === latest && org === currentOrg && element.isConnected;
      button.disabled = true;
      try {
        // A payment can have arrived since the page was opened.
        const now = await load();
        if (!current()) return;
        paymentCodes.set(key, now);
        show(now);
        if (!now.problems.length) modal(tr("QR code to pay"), paymentCodeContent(now));
      } catch (error) { if (current()) fail(error); } finally { button.disabled = false; }
    } }, tr("Show QR code to pay")));
  const update = async (unsaved) => {
    const request = ++latest;
    if (unsaved) {
      element.replaceChildren(h("span", { class: "muted" }, tr("Save the payment details to get a QR code to pay.")));
      return;
    }
    if (paymentCodes.has(key)) show(paymentCodes.get(key));
    try {
      const found = await load();
      if (request !== latest || org !== currentOrg) return;
      paymentCodes.set(key, found);
      show(found);
    } catch (error) {
      if (request === latest && org === currentOrg) show({ problems: [error.message] });
    }
  };
  return { element, update };
}

function paymentCodeContent({ image, transfer, status, doubt, notes }) {
  const rows = [[tr("Payee"), transfer.payee], ["IBAN", transfer.iban.replace(/(.{4})(?=.)/g, "$1 ")], ["BIC", transfer.bic],
    [tr("Amount"), `${transfer.amount} EUR`], [tr("Reference"), transfer.reference], [tr("Text"), transfer.remittance]].filter(([, value]) => value);
  const known = { unpaid: tr("The bank data shows no payment yet."), partial: tr("A part of the invoice is already paid.") }[status];
  return [h("p", {}, tr("Scan the code with your banking app and compare the values there before you approve the payment. BillCraft never pays by itself.")),
    known ? h("p", {}, known) : h("p", { class: "notice small" }, tr`BillCraft does not know whether this invoice is already paid. ${ERP_PAYMENT_DOUBT[doubt] || tr("Check it before you pay.")}`),
    notes.map((note) => h("p", { class: "notice small" }, serverText(note))),
    h("div", { class: "pay-code-view" }, h("img", { src: image, alt: tr("QR code for the payment with the values next to it") }),
      h("dl", { class: "pay-rows" }, rows.map(([label, value]) => [h("dt", {}, label), h("dd", {}, value)])))];
}

function paymentQrText(payloadBase64) {
  try {
    const bytes = atob(payloadBase64);
    const [header, , charset] = bytes.split(/\r?\n/, 3);
    // Match the EPC decoder's charset numbers. atob already maps each byte to
    // its ISO-8859-1 code point, whereas TextDecoder maps that label to Windows-1252.
    const epcEncodings = ["iso-8859-2", "iso-8859-4", "iso-8859-5", "iso-8859-7", "iso-8859-10", "iso-8859-15"];
    const encoding = header === "BCD" && /^[3-8]$/.test(charset) ? epcEncodings[Number(charset) - 3] : "utf-8";
    const text = header === "BCD" && charset === "2" ? bytes :
      new TextDecoder(encoding, { fatal: true, ignoreBOM: true }).decode(Uint8Array.from(bytes, c => c.charCodeAt(0)));
    return /[\u0000-\u0008\u000B\u000C\u000E-\u001F\u007F-\u009F]/.test(text) ? null : text;
  } catch {
    return null;
  }
}

function paymentQrPayload(payloadBase64) {
  const text = paymentQrText(payloadBase64);
  return h("section", { class: "payment-qr-payload" },
    h("h4", {}, tr("Decoded QR payload")),
    text === null ? h("p", { class: "muted small" }, tr("Text preview unavailable. The original bytes are available in Base64.")) :
      text === "" ? h("p", { class: "muted small" }, tr("The decoded payload is empty.")) :
        h("pre", { class: "payment-qr-text" }, text),
    h("h4", {}, tr("Original bytes (Base64)")),
    h("pre", { class: "payment-qr-base64" }, payloadBase64));
}

/** The image of a page with the place of a value marked on it. */
function sourcePage(d, evidence, org) {
  const area = h("div", { class: "payment-source" });
  const status = h("p", { class: "muted small", role: "status" }, evidence.region ? tr("Highlighted region supports this value.") : tr("Whole-page evidence; no precise region available."));
  const mark = (region) => {
    const overlay = h("div", { class: "payment-region", style: `left:${region[0] * 100}%;top:${region[1] * 100}%;width:${(region[2] - region[0]) * 100}%;height:${(region[3] - region[1]) * 100}%` });
    area.append(overlay);
    status.className += " marked";
    return overlay;
  };
  const failed = () => { status.textContent = tr("Page image unavailable. Open the original PDF."); };
  const image = h("img", { alt: tr`Original source page ${evidence.page}`, onerror: failed });
  area.append(image);
  if (evidence.region) mark(evidence.region);
  const path = `/api/documents/${d.id}/payment/pages/${evidence.page}`;
  const options = { credentials: "same-origin", headers: { "X-Org": org } };
  fetch(instancePath(path), options).then(async (response) => {
    if (!response.ok) throw new Error(tr("Source page unavailable"));
    const url = URL.createObjectURL(await response.blob());
    image.onload = image.onerror = () => URL.revokeObjectURL(url);
    image.src = url;
    setTimeout(() => URL.revokeObjectURL(url), 60000);
    // The text of a PDF comes without places, so the server looks for the line.
    if (evidence.region || !evidence.quote) return;
    const found = await fetch(instancePath(`${path}/place?quote=${encodeURIComponent(evidence.quote)}`), options);
    const { region } = found.ok ? await found.json() : {};
    if (!region) return;
    status.textContent = tr("Highlighted region supports this value.");
    mark(region).scrollIntoView?.({ block: "nearest" });
  }).catch(failed);
  return h("div", {}, status, area);
}

function paymentSource(d, evidence, org = currentOrg, payloadBase64 = null, title = tr("Payment source")) {
  if (payloadBase64 == null && openViewer?.id === d.id && openViewer.org === org && openViewer.ready()) {
    openViewer.show(evidence);
    return;
  }
  modal(tr`${title} · page ${evidence.page}`, [
    payloadBase64 == null ? null : paymentQrPayload(payloadBase64),
    sourcePage(d, evidence, org),
    h("a", { href: `/api/documents/${d.id}/pdf#page=${evidence.page}`, target: "_blank", rel: "noopener" }, tr("Open original PDF"))], [], false, null, { nativeDialog: true });
}

// ---------- tags ----------
const REQUIREMENTS = [["optional", tr("Optional")], ["warning", tr("Required (warn on export)")], ["error", tr("Required (block export)")]];
const tagById = (id) => S.tags.tags.find((t) => t.id === id);
const percentText = (percent) => `${new Intl.NumberFormat(locale, { maximumFractionDigits: 2 }).format(percent)} %`;
/** The names of an invoice's tags, with the percentage of each that shares it. */
function effectiveTagNames(d) {
  const shares = new Map((d.shares?.parts || []).map((part) => [part.tag_id, part.percent]));
  return (d.effective_tags || []).map((id) => {
    const name = tagById(id)?.name;
    return name && shares.get(id) ? `${name} ${percentText(shares.get(id))}` : name;
  }).filter(Boolean);
}
function tagNames(d) {
  const names = effectiveTagNames(d);
  return names.length ? h("span", { class: "muted" }, " · " + names.join(", ")) : null;
}
function missingTagsBadge(d) {
  const missing = d.missing_groups || [];
  if (!missing.length) return null;
  const error = missing.some((g) => g.requirement === "error");
  return h("span", { class: "badge " + (error ? "red" : "amber"), title: tr`Missing tag: ${missing.map((g) => g.name).join(", ")}` }, icon("tag"));
}
async function changeDocTag(d, method, path, body) {
  try {
    await api(method, `/api/documents/${d.id}/${path}`, body);
    await reload("docs", "tags"); render();
  } catch (e) { fail(e); }
}
const addDocTag = (d, tagId) => changeDocTag(d, "POST", "tags", { tag_id: tagId });
const removeDocTag = (d, tagId) => changeDocTag(d, "DELETE", `tags/${tagId}`);
const resetDocTag = (d, tagId) => changeDocTag(d, "POST", `tags/${tagId}/reset`);
const resetDocGroup = (d, groupId) => changeDocTag(d, "POST", `tag-groups/${groupId}/reset`);
const clearDocGroup = (d, groupId) => changeDocTag(d, "POST", `tag-groups/${groupId}/clear`);
const LEAVE_EMPTY = "__empty__", DIVIDE = "__divide__";
const resetLink = (title, onclick) => only("editor", h("a", { href: "#", class: "small", title, onclick: (e) => { e.preventDefault(); onclick(); } }, tr("Reset")));
// One choice per group (a group holds at most one tag) plus any number of ungrouped tags. Each
// assignment shows whether a rule or a person made it; a person's choice can be reset to the
// rule's, and the rule's result stays visible while a manual choice hides it.
function tagEditor(d) {
  const effective = new Set(d.effective_tags || []);
  const missing = new Map((d.missing_groups || []).map((g) => [g.id, g]));
  const details = d.tag_details || { groups: [], ungrouped: [] };
  const groupInfo = new Map(details.groups.map((g) => [g.group_id, g]));
  const rows = S.tags.groups.map((g) => {
    const tags = S.tags.tags.filter((t) => t.group_id === g.id);
    const info = groupInfo.get(g.id) || {};
    const rule = info.automatic_shares || tagById(info.automatic_tag_id)?.name;
    const shares = info.divided ? d.shares : null;
    // An invoice is divided by one group at most.
    const divisible = can("editor") && tags.length > 1 && (shares || !d.shares);
    const ruleName = ruleById(info.rule_id)?.name;
    const overridden = info.source === "manual" || info.source === "cleared";
    const value = info.source === "manual" ? (shares ? DIVIDE : info.tag_id) : info.source === "cleared" ? LEAVE_EMPTY : "";
    const select = sel(value, [["", rule ? tr`${rule} (rule)` : "—"], [LEAVE_EMPTY, tr("Leave empty")], ...tags.map((t) => [t.id, t.name]), ...(divisible || value === DIVIDE ? [[DIVIDE, shares && value === DIVIDE ? tr("Divided") : tr("Divide…")]] : [])], {
      onchange: (e) => {
        const v = e.target.value;
        if (v === DIVIDE) { e.target.value = value; divideDialog(d, g); }
        else if (v === LEAVE_EMPTY) clearDocGroup(d, g.id);
        else if (v) addDocTag(d, v);
        else resetDocGroup(d, g.id);
      },
    });
    const m = missing.get(g.id);
    const origin = overridden
      ? h("span", { class: "small muted", title: rule ? tr`The rule chose ${rule}` : tr("No rule chose a tag") },
        h("span", { class: "badge" }, info.source === "cleared" ? tr("Left empty") : tr("Manual")), rule && rule !== tagById(info.tag_id)?.name ? tr` · Rule: ${rule} · ` : " · ",
        resetLink(tr("Use the rule's result again"), () => resetDocGroup(d, g.id)))
      : info.source === "automatic" ? h("span", { class: "badge", style: "justify-self:start", title: ruleName ? tr`Chosen by the rule ${ruleName}` : tr("Chosen by a tagging rule") }, ruleName ? tr`Rule: ${ruleName}` : tr("Rule")) : null;
    return h("div", { style: "display:grid;grid-template-columns:120px minmax(0,1fr) auto;gap:4px 8px;align-items:center" }, h("span", { class: "small" }, g.name), select,
      m ? h("span", { class: "badge " + (m.requirement === "error" ? "red" : "amber") }, m.requirement === "error" ? tr("Required before export") : tr("Recommended")) : h("span"),
      origin ? h("span") : null, origin, shares ? sharesList(d, g, shares) : null);
  });
  const ungrouped = S.tags.tags.filter((t) => !t.group_id);
  const info = new Map(details.ungrouped.map((u) => [u.tag_id, u]));
  const chips = [];
  for (const t of ungrouped) {
    const u = info.get(t.id);
    if (effective.has(t.id)) {
      const manual = u?.manual, automatic = u?.automatic;
      const ruleName = ruleById(u?.rule_id)?.name;
      chips.push(h("span", { class: "pill", title: manual ? (automatic ? tr("Added manually; a rule also chose it") : tr("Added manually")) : ruleName ? tr`Chosen by the rule ${ruleName}` : tr("Chosen by a tagging rule") },
        t.name, " ", h("span", { class: "small" }, manual ? tr("· manual") : tr("· rule")), " ",
        manual && automatic && can("editor") ? [h("a", { href: "#", title: tr("Let the rules decide again"), onclick: (e) => { e.preventDefault(); resetDocTag(d, t.id); } }, "↺"), " "] : null,
        only("editor", h("a", { href: "#", title: tr("Remove"), onclick: (e) => { e.preventDefault(); removeDocTag(d, t.id); } }, "×"))));
    } else if (u?.excluded) {
      chips.push(h("span", { class: "pill", title: tr("A rule chose this tag; it was removed manually") },
        h("s", {}, t.name), " ", only("editor", h("a", { href: "#", title: tr("Let the rules decide again"), onclick: (e) => { e.preventDefault(); resetDocTag(d, t.id); } }, tr("Undo")))));
    }
  }
  const addable = ungrouped.filter((t) => !effective.has(t.id));
  if (addable.length) chips.push(sel("", [["", tr("Add tag…")], ...addable.map((t) => [t.id, t.name])], { style: "width:auto;min-width:140px", onchange: (e) => e.target.value && addDocTag(d, e.target.value) }));
  if (!rows.length && !ungrouped.length) return h("div", { class: "muted small" }, trParts`No tags yet. ${may("tags:change") ? h("a", { href: "#/settings/tags" }, tr("Create tags")) : null}`);
  const waiting = d.awaiting_text ? h("div", { class: "hint" }, tr("Tagging rules are waiting for the PDF text; automatic export waits too.")) : null;
  return h("div", { style: "display:grid;gap:6px" }, rows, ungrouped.length ? h("div", { class: "chips", style: "align-items:center" }, chips) : null, waiting);
}

/** What each tag gets of a divided invoice. */
function sharesList(d, g, shares) {
  return h("div", { style: "grid-column:2 / -1" },
    shares.problem ? h("div", { class: "notice small", style: "margin:4px 0" }, tr("The shares do not add up to the total any more. Divide the invoice again.")) : null,
    h("div", { class: "shares" }, shares.parts.map((part) => [
      h("span", {}, part.tag), h("span", { class: "num" }, part.percent ? percentText(part.percent) : ""),
      h("span", { class: "num" }, part.total ? shareMoney(part.total, shares.currency) : "–")])),
    h("div", { class: "small muted" }, shares.name ? tr`Saved shares: ${shares.name}` : null, shares.name && can("editor") ? " · " : null,
      only("editor", h("a", { href: "#", onclick: (e) => { e.preventDefault(); divideDialog(d, g); } }, tr("Change shares")))));
}
const shareMoney = (amount, currency) => money({ amount: Number(amount), currency });
/** A number as people type it, with a comma or a point, as an exact decimal. */
function typedDecimal(text) {
  const value = text.replace(/[\s%]/g, "");
  const point = Math.max(value.lastIndexOf(","), value.lastIndexOf("."));
  return point < 0 ? value : `${value.slice(0, point).replace(/[.,]/g, "")}.${value.slice(point + 1)}`;
}
/** Divides 100 % among a number of tags, so that the parts add up. */
function equalShares(count) {
  const upTo = (index) => Math.round(10000 * index / count);
  return Array.from({ length: count }, (_, index) => String((upTo(index + 1) - upTo(index)) / 100));
}

/** A line for each tag of a group: whether it takes part, its share, and what that is in money. */
function shareRows(g, parts, { unit = () => "%", onchange = () => {} } = {}) {
  let rows = [];
  const element = h("div", { class: "share-rows" });
  const set = (parts) => {
    const values = new Map(parts.map((part) => [part.tag, part.share]));
    rows = S.tags.tags.filter((t) => t.group_id === g.id).map((t) => {
      const box = h("input", { type: "checkbox", checked: values.has(t.id) });
      const share = inp(values.get(t.id) || "", { inputmode: "decimal", "aria-label": tr`Share of ${t.name}` });
      const unitText = h("span", { class: "muted small" }), result = h("span", { class: "num muted small" });
      box.onchange = () => { if (!box.checked) share.value = ""; else share.focus(); onchange(); };
      share.oninput = () => { box.checked = !!share.value.trim(); onchange(); };
      return { id: t.id, box, share, unitText, result, nodes: [h("label", {}, box, h("span", {}, t.name)), share, unitText, result] };
    });
    element.replaceChildren(...rows.flatMap((row) => row.nodes));
    units();
  };
  const units = () => rows.forEach((row) => { row.unitText.textContent = unit(); });
  const read = () => rows.filter((row) => row.box.checked).map((row) => ({ tag: row.id, share: typedDecimal(row.share.value) }));
  const equal = () => {
    if (rows.filter((row) => row.box.checked).length < 2) rows.forEach((row) => { row.box.checked = true; });
    const chosen = rows.filter((row) => row.box.checked);
    equalShares(chosen.length).forEach((share, index) => { chosen[index].share.value = share; });
    onchange();
  };
  const results = (found) => rows.forEach((row) => { row.result.textContent = found?.get(row.id) || ""; });
  set(parts);
  return { element, set, read, equal, units, results };
}
/** What is missing to 100 %, or to the amount of the invoice. */
function shareSum(parts, whole, text) {
  const sum = parts.reduce((sum, part) => sum + Math.round((Number(part.share) || 0) * 100), 0) / 100;
  const rest = Math.round((whole - sum) * 100) / 100;
  return rest === 0 ? tr`Sum: ${text(sum)}` : rest > 0 ? tr`Sum: ${text(sum)}, ${text(rest)} missing` : tr`Sum: ${text(sum)}, ${text(-rest)} too much`;
}

/** Divides an invoice among the tags of a group, by percentages, amounts or saved shares. */
function divideDialog(d, g) {
  const old = d.shares?.group_id === g.id ? d.shares : null;
  const total = d.amount == null ? null : Math.abs(d.amount);
  const savedShares = S.tags.shares.filter((saved) => saved.group === g.id);
  const saved = sel(savedShares.some((entry) => entry.id === old?.saved) && !sharesDiffer(old, savedShares) ? old.saved : "", [["", tr("Enter them below")], ...savedShares.map((entry) => [entry.id, entry.name])]);
  const basis = sel(old?.basis || "percent", [["percent", tr("Percentages")], ...(total ? [["amount", tr("Amounts")]] : [])]);
  const byAmount = () => basis.value === "amount";
  const sum = h("div", { class: "small", role: "status" });
  const problem = h("div", { class: "small", role: "status", style: "color:var(--red)" });
  const keep = checkbox(tr("Save these shares for other invoices"), false);
  const name = inp("", { placeholder: tr("For example Building insurance"), "aria-label": tr("Name of the saved shares") });
  const keepRow = h("div", {}, keep, name);
  let request = 0, timer;
  const input = () => saved.value ? { saved: saved.value } : { basis: basis.value, parts: rows.read() };
  const check = async () => {
    const current = ++request;
    const body = input();
    const filled = body.saved || (body.parts.length > 1 && body.parts.every((part) => part.share));
    let shown = null, text = "";
    if (filled) {
      try { shown = await api("POST", `/api/documents/${d.id}/shares`, { ...body, dry_run: true }); }
      catch (error) { text = error.message; }
    }
    if (current !== request) return;
    problem.textContent = text;
    rows.results(shown && new Map(shown.parts.map((part) => [part.tag_id, byAmount() ? part.percent && percentText(part.percent) : part.total && shareMoney(part.total, shown.currency)])));
  };
  const changed = () => {
    const text = byAmount() ? (value) => shareMoney(value, d.currency) : percentText;
    sum.textContent = shareSum(rows.read(), byAmount() ? total : 100, text);
    rows.units();
    equal.hidden = byAmount();
    keepRow.hidden = byAmount() || !!saved.value || !may("tags:change");
    name.hidden = !keep.input.checked;
    request++;
    clearTimeout(timer);
    timer = setTimeout(check, 250);
  };
  const rows = shareRows(g, old ? old.parts.map((part) => ({ tag: part.tag_id, share: part.share })) : [],
    { unit: () => byAmount() ? d.currency || "" : "%", onchange: () => { saved.value = ""; changed(); } });
  const equal = h("button", { class: "btn sm", onclick: (e) => { e.preventDefault(); rows.equal(); } }, tr("Equal parts"));
  saved.onchange = () => {
    const entry = savedShares.find((entry) => entry.id === saved.value);
    if (entry) { basis.value = "percent"; rows.set(entry.parts); }
    changed();
  };
  basis.onchange = () => { saved.value = ""; rows.set([]); changed(); };
  keep.input.onchange = changed;
  modal(tr`Divide by ${g.name}`, [
    h("p", { class: "muted small" }, tr("The shares apply to the whole invoice: the total and every tax are divided, and the parts always add up. In the monthly export, the PDF is once in the folder “Shared”.")),
    savedShares.length ? field(tr("Saved shares"), saved) : null,
    total ? field(tr("Divide by"), basis) : null,
    field(tr("Shares"), rows.element),
    h("div", { class: "row", style: "margin-bottom:10px" }, equal, sum), problem, keepRow,
  ], [{ label: tr("Divide"), class: "primary", onclick: async () => {
    let body = input();
    if (!keepRow.hidden && keep.input.checked) {
      // Checked first, so that shares that do not fit are not saved.
      await api("POST", `/api/documents/${d.id}/shares`, { ...body, dry_run: true });
      const created = await api("POST", "/api/saved-shares", { name: name.value, parts: body.parts });
      body = { saved: created.id };
    }
    await api("POST", `/api/documents/${d.id}/shares`, body);
    await reload("docs", "tags"); render();
  } }]);
  changed();
}
/** Whether saved shares changed since an invoice got its copy. */
function sharesDiffer(shares, savedShares) {
  const text = (parts, id) => JSON.stringify(parts.map((part) => [part[id], part.share]));
  const saved = savedShares.find((entry) => entry.id === shares.saved);
  return !saved || text(saved.parts, "tag") !== text(shares.parts, "tag_id");
}

// ---------- saved shares ----------
const sharesText = (saved) => saved.parts.map((part) => `${tagById(part.tag)?.name || tr("a removed tag")} ${percentText(part.share)}`).join(", ");
const groupName = (id) => S.tags.groups.find((g) => g.id === id)?.name;
/** Groups that can divide an invoice. */
const sharingGroups = () => S.tags.groups.filter((g) => S.tags.tags.filter((t) => t.group_id === g.id).length > 1);
function savedSharesDialog(entry) {
  const groups = entry ? S.tags.groups.filter((g) => g.id === entry.group) : sharingGroups();
  const name = inp(entry?.name || "", { placeholder: tr("For example Building insurance") });
  const group = sel(groups[0].id, groups.map((g) => [g.id, g.name]), { disabled: !!entry });
  const sum = h("div", { class: "small", role: "status" });
  const box = h("div", {});
  let rows;
  const show = () => {
    const changed = () => { sum.textContent = shareSum(rows.read(), 100, percentText); };
    rows = shareRows(groups.find((g) => g.id === group.value), entry?.parts || [], { onchange: changed });
    box.replaceChildren(rows.element);
    changed();
  };
  group.onchange = show;
  show();
  modal(entry ? tr("Edit saved shares") : tr("Add saved shares"), [
    field(tr("Name"), name), field(tr("Group"), group), field(tr("Shares"), box),
    h("div", { class: "row", style: "margin-bottom:10px" }, h("button", { class: "btn sm", onclick: (e) => { e.preventDefault(); rows.equal(); } }, tr("Equal parts")), sum),
    entry ? h("p", { class: "muted small" }, tr("Invoices that are already divided keep their shares.")) : null,
  ], [{ label: entry ? tr("Save") : tr("Add"), class: "primary", onclick: async () => {
    const body = { name: name.value, parts: rows.read() };
    if (entry) await api("PATCH", `/api/saved-shares/${entry.id}`, body); else await api("POST", "/api/saved-shares", body);
    await reload("tags"); render();
  } }]);
}
function savedSharesSection() {
  const groups = sharingGroups();
  return h("div", { class: "rows", style: "margin-bottom:14px" },
    h("div", { class: "rowi", style: "background:var(--muted)" }, h("div", { class: "t" }, h("div", {}, h("b", {}, tr("Saved shares"))),
      h("div", { class: "d" }, tr("Divide an invoice among tags of one group, for example an insurance for two houses. Rules can use saved shares."))),
      h("button", { class: "btn sm", disabled: !groups.length, title: groups.length ? null : tr("Create a group with two tags first"), onclick: () => savedSharesDialog() }, icon("plus"), tr("Shares"))),
    S.tags.shares.length ? S.tags.shares.map((entry) => rowItem(entry.name, `${groupName(entry.group)}: ${sharesText(entry)}`,
      h("div", { class: "row", style: "flex-wrap:nowrap" },
        h("button", { class: "btn sm ghost", onclick: () => savedSharesDialog(entry) }, tr("Edit")),
        h("button", { class: "btn sm ghost danger", onclick: () => confirmBox(tr("Delete saved shares"), tr`Delete ${entry.name}? Invoices keep the shares that they have.`, tr("Delete"),
          async () => { await api("DELETE", `/api/saved-shares/${entry.id}`); await reload("tags"); render(); }) }, tr("Delete")))))
      : h("div", { class: "rowi muted small" }, tr("No saved shares yet.")));
}

// Change the tags of many invoices: preview what changes (including tags replaced within a
// group), then apply.
function bulkTagDialog(ids) {
  if (!S.tags.tags.length) return needsSettings(tr("Create tags first"), "#/settings/tags");
  const ACTIONS = [["add", tr("Set tag")], ["remove", tr("Remove tag")], ...(S.tags.groups.length ? [["reset", tr("Reset group to rules")], ["clear", tr("Leave group empty")]] : [])];
  const action = sel("add", ACTIONS);
  const target = sel("", []);
  const hint = h("div", { class: "hint" });
  const fill = () => {
    const groups = action.value === "reset" || action.value === "clear";
    const options = groups ? S.tags.groups.map((g) => [g.id, g.name])
      : S.tags.tags.map((t) => [t.id, t.group_id ? `${S.tags.groups.find((g) => g.id === t.group_id)?.name}: ${t.name}` : t.name]);
    target.replaceChildren(...options.map(([v, l]) => h("option", { value: v }, l)));
    hint.textContent = {
      add: tr("Set manually: the tag stays when tagging rules change. A tag from a group replaces the group's current tag."),
      remove: tr("A tag chosen by a rule stays removed until it is reset."),
      reset: tr("Drops manual choices in the group so the rules' result applies again."),
      clear: tr("The group stays empty even when a rule chooses a tag. Required groups are still reported as missing."),
    }[action.value];
  };
  action.onchange = fill; fill();
  const body = () => {
    const key = { add: "add", remove: "remove", reset: "reset_groups", clear: "clear_groups" }[action.value];
    return { ids, [key]: [target.value] };
  };
  modal(trn(ids.length, "Tags for {0} invoice", "Tags for {0} invoices", ids.length), [field(tr("Change"), action), field(tr("Tag or group"), target), hint],
    [{ label: tr("Continue"), class: "primary", onclick: async () => {
      if (!target.value) throw new Error(tr("Choose a tag or group"));
      const request = body();
      const preview = await api("POST", "/api/documents/tags", { ...request, dry_run: true });
      if (!preview.changed) { toast(preview.still_divided ? trn(preview.still_divided, "{0} divided invoice keeps its tags. Change its shares instead.", "{0} divided invoices keep their tags. Change their shares instead.", preview.still_divided) : tr("Nothing to change")); return; }
      setTimeout(() => bulkTagConfirm(request, preview), 0);
    } }]);
}
function bulkTagSummary(r) {
  const name = (id) => tagById(id)?.name || tr("a removed tag");
  const lines = [];
  for (const a of r.added || []) {
    if (a.added) lines.push(trn(a.added, "{0} invoice gets {1}.", "{0} invoices get {1}.", a.added, name(a.tag_id)));
    for (const x of a.replaced) lines.push(x.from_rule ? tr`Replaces ${name(x.tag_id)} on ${invoicesText(x.invoices)} (chosen by a rule).` : tr`Replaces ${name(x.tag_id)} on ${invoicesText(x.invoices)}.`);
    if (a.already) lines.push(trn(a.already, "{0} invoice already has it (kept as a manual choice).", "{0} invoices already have it (kept as a manual choice).", a.already));
  }
  for (const x of r.removed || []) lines.push(trn(x.invoices, "{0} invoice loses {1}.", "{0} invoices lose {1}.", x.invoices, name(x.tag_id)));
  if (r.undivided) lines.push(trn(r.undivided, "{0} invoice is no longer divided.", "{0} invoices are no longer divided.", r.undivided));
  if (r.still_divided) lines.push(trn(r.still_divided, "{0} divided invoice keeps its tags. Change its shares instead.", "{0} divided invoices keep their tags. Change their shares instead.", r.still_divided));
  lines.push(trn(r.changed, "{0} of {1} invoices changes.", "{0} of {1} invoices change.", r.changed, r.invoices));
  return lines;
}
function bulkTagConfirm(request, preview) {
  modal(tr("Change tags?"), h("ul", {}, bulkTagSummary(preview).map((l) => h("li", {}, l))),
    [{ label: tr("Apply"), class: "primary", onclick: async () => {
      const r = await api("POST", "/api/documents/tags", request);
      toast(trn(r.changed, "Tags changed on {0} invoice", "Tags changed on {0} invoices", r.changed));
      await reload("docs", "tags"); render();
    } }]);
}

function nameDialog(title, value, save) {
  const n = inp(value);
  modal(title, [field(tr("Name"), n)], [{ label: tr("Save"), class: "primary", onclick: async () => { await save(n.value); await reload("tags"); render(); } }]);
}
function newTagDialog(groupId) {
  const n = inp("");
  const g = sel(groupId || "", [["", tr("No group")], ...S.tags.groups.map((x) => [x.id, x.name])]);
  modal(tr("Add tag"), [field(tr("Name"), n), field(tr("Group"), g, tr("An invoice has at most one tag from each group. Ungrouped tags can be combined freely. The group can't be changed later."))],
    [{ label: tr("Add"), class: "primary", onclick: async () => { await api("POST", "/api/tags", { name: n.value, group_id: g.value || null }); await reload("tags"); render(); } }]);
}
function newGroupDialog() {
  const n = inp("");
  const r = sel("optional", REQUIREMENTS);
  modal(tr("Add tag group"), [field(tr("Name"), n, tr("For example Cost center or Project.")), field(tr("Requirement"), r, tr("Required groups are checked when invoices are exported."))],
    [{ label: tr("Add"), class: "primary", onclick: async () => { await api("POST", "/api/tag-groups", { name: n.value, requirement: r.value }); await reload("tags"); render(); } }]);
}
function tagsSettings() {
  const tagRow = (t) => rowItem(t.name, trn(t.invoices, "{0} invoice", "{0} invoices", t.invoices),
    h("div", { class: "row", style: "flex-wrap:nowrap" },
      h("button", { class: "btn sm ghost", onclick: () => nameDialog(tr("Rename tag"), t.name, (name) => api("PATCH", `/api/tags/${t.id}`, { name })) }, tr("Rename")),
      h("button", { class: "btn sm ghost danger", onclick: () => confirmBox(tr("Delete tag"), t.invoices ? trn(t.invoices, "Delete {0}? It is removed from {1} invoice.", "Delete {0}? It is removed from {1} invoices.", t.name, t.invoices) : tr`Delete ${t.name}?`, tr("Delete"),
        async () => { const r = await api("DELETE", `/api/tags/${t.id}`); const note = disabledRulesNote(r); if (note) toast(tr`${t.name} has been deleted${note}`); await reload("tags", "docs", "rules"); render(); }) }, tr("Delete"))));
  const section = (head, tags, empty) => h("div", { class: "rows", style: "margin-bottom:14px" }, head, tags.length ? tags.map(tagRow) : h("div", { class: "rowi muted small" }, empty));
  const groups = S.tags.groups.map((g) => section(
    h("div", { class: "rowi", style: "background:var(--muted)" }, icon("tag"), h("div", { class: "t" }, h("div", {}, h("b", {}, g.name)), h("div", { class: "d" }, tr("Group · one tag per invoice"))),
      sel(g.requirement, REQUIREMENTS, { title: tr("Requirement"), style: "width:auto", onchange: async (e) => { try { await api("PATCH", `/api/tag-groups/${g.id}`, { requirement: e.target.value }); toast(tr("Group updated")); } catch (err) { fail(err); } await reload("tags", "docs"); render(); } }),
      h("button", { class: "btn sm", onclick: () => newTagDialog(g.id) }, icon("plus"), tr("Tag")),
      h("button", { class: "btn sm ghost", onclick: () => nameDialog(tr("Rename group"), g.name, (name) => api("PATCH", `/api/tag-groups/${g.id}`, { name })) }, tr("Rename")),
      h("button", { class: "btn sm ghost danger", onclick: () => confirmBox(tr("Delete group"), tr`Delete the group ${g.name}? Its tags stay on their invoices without a group.`, tr("Delete"),
        async () => { await api("DELETE", `/api/tag-groups/${g.id}`); await reload("tags", "docs"); render(); }) }, tr("Delete"))),
    S.tags.tags.filter((t) => t.group_id === g.id), tr("No tags in this group yet.")));
  const ungrouped = section(h("div", { class: "rowi", style: "background:var(--muted)" }, h("div", { class: "t" }, h("div", {}, h("b", {}, tr("Ungrouped tags"))), h("div", { class: "d" }, tr("Any number per invoice")))),
    S.tags.tags.filter((t) => !t.group_id), tr("No ungrouped tags."));
  return h("div", { class: "content", style: "max-width:900px" }, lockedUnless(may("tags:change"),
    h("div", { class: "row", style: "margin-bottom:16px;flex-wrap:nowrap" }, h("div", { style: "flex:1;min-width:0" }, h("h2", { style: "margin:0" }, tr("Tags")), h("div", { class: "muted" }, tr("Classify invoices. Each group allows one tag per invoice; mark a group as required to check it on export."))),
      h("button", { class: "btn", onclick: newGroupDialog }, icon("plus"), tr("Add group")), h("button", { class: "btn primary", onclick: () => newTagDialog() }, icon("plus"), tr("Add tag"))),
    groups, ungrouped, savedSharesSection()), lockedUnless(may("rules:change"), rulesSection()));
}

// ---------- tagging rules ----------
const ruleById = (id) => id ? S.rules.find((r) => r.id === id) : undefined;
const CONDITION_FIELDS = [["vendor", tr("Vendor is")], ["subject_contains", tr("Email subject contains")], ["pdf_contains", tr("PDF text contains")]];
function disabledRulesNote(r) {
  const names = r?.disabled_rules || [];
  return names.length ? `. ${names.length === 1 ? tr("Disabled rule") : tr("Disabled rules")}: ${names.join(", ")}` : "";
}
function conditionText(c) {
  if (c.field === "vendor") return tr`vendor is ${S.vendors.find((v) => v.id === c.vendor_id)?.name || tr("a deleted vendor")}`;
  return c.field === "pdf_contains" ? tr`PDF text contains “${c.text}”` : tr`email subject contains “${c.text}”`;
}
function ruleSummary(r) {
  const tags = r.tags.map((id) => tagById(id)?.name).filter(Boolean);
  const shares = S.tags.shares.find((entry) => entry.id === r.shares);
  if (shares) tags.push(tr`divided by ${shares.name}`);
  return tr`If ${listText(r.conditions.map(conditionText))} → ${tags.length ? tags.join(", ") : tr("no tags")}`;
}
async function saveRuleOrder(ids) {
  try { await api("POST", "/api/tagging-rules/order", { ids }); } catch (e) { fail(e); }
  await reload("rules"); render();
}
function rulesSection() {
  const rules = S.rules;
  const move = (i, by) => { const ids = rules.map((r) => r.id); [ids[i], ids[i + by]] = [ids[i + by], ids[i]]; saveRuleOrder(ids); };
  const rows = rules.map((r, i) => h("div", { class: "rowi" },
    h("span", { class: "muted small", style: "width:22px;text-align:right" }, `${i + 1}.`),
    h("div", { class: "t" }, h("div", {}, h("b", {}, r.name), r.enabled ? null : [" ", h("span", { class: "badge" }, tr("Disabled"))]), h("div", { class: "d" }, ruleSummary(r))),
    h("div", { class: "row", style: "flex-wrap:nowrap" },
      h("input", { type: "checkbox", role: "switch", checked: r.enabled, title: tr("Enabled"), "aria-label": tr`Enable rule ${r.name}`, onchange: async (e) => {
        try { await api("PATCH", `/api/tagging-rules/${r.id}`, { enabled: e.target.checked }); toast(e.target.checked ? tr("Rule enabled") : tr("Rule disabled")); } catch (err) { fail(err); }
        await reload("rules"); render();
      } }),
      h("button", { class: "btn sm ghost", title: tr("Higher priority"), disabled: i === 0, onclick: () => move(i, -1) }, "↑"),
      h("button", { class: "btn sm ghost", title: tr("Lower priority"), disabled: i === rules.length - 1, onclick: () => move(i, 1) }, "↓"),
      h("button", { class: "btn sm ghost", onclick: () => ruleDialog(r) }, tr("Edit")),
      h("button", { class: "btn sm ghost danger", onclick: () => confirmBox(tr("Delete rule"), tr`Delete the rule ${r.name}? Invoices keep their tags until they are re-evaluated.`, tr("Delete"),
        async () => { await api("DELETE", `/api/tagging-rules/${r.id}`); await reload("rules"); render(); }) }, tr("Delete")))));
  return h("div", { style: "margin-top:24px" },
    h("div", { class: "row", style: "margin-bottom:10px;flex-wrap:nowrap" },
      h("div", { style: "flex:1;min-width:0" }, h("h3", { style: "margin:0" }, tr("Tagging rules")),
        h("div", { class: "muted small" }, tr("Rules tag new invoices automatically. A rule applies when all its conditions hold. Higher rules win a group; manual choices always win. Changing a rule doesn't change existing invoices until you re-evaluate them."))),
      h("button", { class: "btn", onclick: reevaluateDialog }, tr("Re-evaluate invoice tags")),
      h("button", { class: "btn primary", disabled: !S.tags.tags.length, title: S.tags.tags.length ? null : tr("Create tags first"), onclick: () => ruleDialog() }, icon("plus"), tr("Add rule"))),
    h("div", { class: "rows" }, rows.length ? rows : h("div", { class: "rowi muted small" }, tr("No tagging rules yet."))));
}

// Create or edit a rule: conditions (all must hold) and the tags it assigns, one per group.
function ruleDialog(rule) {
  const name = inp(rule?.name || "", { placeholder: tr("For example Acme hosting") });
  const enabled = checkbox(tr("Enabled"), rule ? rule.enabled : true, null, true);
  const list = h("div", { style: "display:grid;gap:6px" });
  const conditions = [];
  const addCondition = (c = { field: "vendor" }) => {
    const kind = sel(c.field, CONDITION_FIELDS, { style: "width:auto" });
    const vendor = sel(c.vendor_id || "", [["", tr("Choose a vendor…")], ...S.vendors.map((v) => [v.id, v.name])]);
    const text = inp(c.text || "", { placeholder: tr("Text, case doesn't matter") });
    const value = h("div", { style: "flex:1;min-width:0" });
    const show = () => value.replaceChildren(kind.value === "vendor" ? vendor : text);
    kind.onchange = show; show();
    const entry = { read: () => kind.value === "vendor" ? { field: "vendor", vendor_id: vendor.value } : { field: kind.value, text: text.value } };
    const row = h("div", { class: "row", style: "flex-wrap:nowrap" }, kind, value,
      h("button", { class: "btn sm ghost", title: tr("Remove condition"), onclick: () => { conditions.splice(conditions.indexOf(entry), 1); row.remove(); } }, "×"));
    conditions.push(entry); list.append(row);
  };
  (rule?.conditions?.length ? rule.conditions : [{ field: "vendor" }]).forEach(addCondition);
  const chosen = new Set(rule?.tags || []);
  const groupSelects = S.tags.groups.map((g) => {
    const tags = S.tags.tags.filter((t) => t.group_id === g.id);
    const current = tags.find((t) => chosen.has(t.id))?.id || "";
    return [g, sel(current, [["", "—"], ...tags.map((t) => [t.id, t.name])])];
  });
  const boxes = S.tags.tags.filter((t) => !t.group_id).map((t) => [t, h("input", { type: "checkbox", checked: chosen.has(t.id) })]);
  const tagFields = h("div", { style: "display:grid;gap:6px" },
    groupSelects.map(([g, s]) => h("div", { style: "display:grid;grid-template-columns:120px minmax(0,1fr);gap:8px;align-items:center" }, h("span", { class: "small" }, g.name), s)),
    boxes.length ? h("div", { class: "chips" }, boxes.map(([t, b]) => h("label", { class: "pill", style: "display:inline-flex;gap:6px;align-items:center;font-weight:normal;font-size:13px;padding:3px 10px;cursor:pointer" }, b, t.name))) : null);
  const shares = sel(rule?.shares || "", [["", tr("Do not divide")], ...S.tags.shares.map((entry) => [entry.id, `${entry.name} (${groupName(entry.group)})`])]);
  modal(rule ? tr("Edit tagging rule") : tr("Add tagging rule"), [
    field(tr("Name"), name),
    field(tr("Conditions"), [list, h("div", {}, h("button", { class: "btn sm", style: "margin-top:6px", onclick: () => addCondition({ field: "subject_contains" }) }, icon("plus"), tr("Condition")))],
      tr("All conditions must hold. Text is matched ignoring case and spacing; an invoice without an email subject or readable PDF text doesn't match a text condition.")),
    field(tr("Assign tags"), tagFields, tr("At most one tag per group. A higher rule that also matches wins the group.")),
    S.tags.shares.length ? field(tr("Divide the invoice"), shares, tr("By saved shares, instead of one tag from their group.")) : null,
    enabled,
  ], [{ label: rule ? tr("Save") : tr("Add"), class: "primary", onclick: async () => {
    const body = {
      name: name.value, enabled: enabled.input.checked,
      conditions: conditions.map((c) => c.read()),
      tags: [...groupSelects.map(([, s]) => s.value).filter(Boolean), ...boxes.filter(([, b]) => b.checked).map(([t]) => t.id)],
      shares: shares.value,
    };
    if (rule) await api("PATCH", `/api/tagging-rules/${rule.id}`, body); else await api("POST", "/api/tagging-rules", body);
    toast(rule ? tr("Rule saved") : tr("Rule added"));
    await reload("rules"); render();
  } }], true);
}

// Re-evaluate invoice tags: choose the scope, preview what changes, then apply.
function reevaluateDialog() {
  const since = h("input", { type: "date" });
  const undated = checkbox(tr("Include invoices without an invoice date"), true);
  modal(tr("Re-evaluate invoice tags"), [
    h("p", {}, tr("Runs all current enabled tagging rules again for every invoice in the scope, including invoices that already have tags. Tags chosen by rules that no longer apply are removed; manual choices stay in place. Nothing changes until you apply the preview.")),
    field(tr("Invoices dated from"), since, tr("Inclusive invoice date. Leave empty for all dates. Invoices in Recently Deleted are left out.")),
    undated,
  ], [{ label: tr("Preview"), class: "primary", onclick: async () => {
    const scope = { since: since.value || null, include_undated: undated.input.checked };
    const report = await api("POST", "/api/tagging-rules/reevaluate", { ...scope, dry_run: true });
    setTimeout(() => reevaluatePreview(scope, report), 0);
  } }]);
}
function reevaluatePreview(scope, r) {
  const tag = (id) => tagById(id)?.name || tr("a removed tag");
  const rule = (id) => ruleById(id)?.name;
  const by = (id) => rule(id) ? ` (${rule(id)})` : "";
  const textLabels = { pending: tr("not read yet"), failed: tr("failed"), unavailable: tr("PDF tools missing"), partial: tr("partly read"), empty: tr("no text"), extracted: tr("read") };
  const summary = [
    tr`${invoicesText(r.invoices)} in scope (${scope.since ? tr`from ${fmtDate(scope.since)}` : tr("all dates")}, ${scope.include_undated ? tr("including undated") : tr("without undated")}).`,
    trn(r.affected, "{0} invoice changes its rule results: {1} added, {2} removed, {3} replaced.", "{0} invoices change their rule results: {1} added, {2} removed, {3} replaced.", r.affected, r.automatic.added, r.automatic.removed, r.automatic.replaced),
    trn(r.effective_changed, "{0} invoice changes the tags it shows.", "{0} invoices change the tags they show.", r.effective_changed),
    r.overrides_kept ? trn(r.overrides_kept, "{0} invoice keeps a manual choice that hides a changed rule result.", "{0} invoices keep a manual choice that hides a changed rule result.", r.overrides_kept) : null,
    r.undecided ? tr`${invoicesText(r.undecided)} could not be fully evaluated because the PDF text is ${Object.entries(r.text).map(([k, c]) => `${textLabels[k] || k} (${c})`).join(", ")}; PDF conditions don't match them.` : null,
  ].filter(Boolean);
  const entry = (e) => {
    const changes = [
      ...e.automatic.added.map((x) => `+ ${tag(x.tag_id)}${by(x.rule_id)}`),
      ...e.automatic.removed.map((x) => `− ${tag(x.tag_id)}`),
      ...e.automatic.replaced.map((x) => `${tag(x.from)} → ${tag(x.to)}${by(x.rule_id)}`),
      ...(e.shares ? [tr`Divided: ${e.shares.from || "–"} → ${e.shares.to || "–"}` + by(e.shares.rule_id)] : []),
    ];
    const kept = e.overrides_kept.map((o) => o.kind === "manual" ? tr`manual ${tag(o.tag_id)} stays` : o.kind === "cleared" ? tr("group left empty stays") : tr`removed ${tag(o.tag_id)} stays removed`);
    return h("li", {}, h("b", {}, e.vendor || tr("Unknown Vendor")), " ", e.invoice_id || "", h("span", { class: "muted" }, ` · ${e.date ? fmtDate(e.date) : tr("no date")}`),
      changes.length ? h("div", { class: "small" }, changes.join(" · ")) : null,
      kept.length ? h("div", { class: "small muted" }, tr`Manual: ${kept.join(" · ")}`) : null,
      e.undecided_rules.length ? h("div", { class: "small muted" }, tr`PDF text ${textLabels[e.text_status] || e.text_status}: ${e.undecided_rules.map((id) => rule(id) || tr("a rule")).join(", ")} undecided`) : null);
  };
  const list = r.listed.length ? [h("ul", { style: "max-height:320px;overflow:auto" }, r.listed.map(entry)), r.unlisted ? h("div", { class: "hint" }, tr`And ${n(r.unlisted)} more.`) : null] : null;
  modal(tr("Re-evaluate invoice tags?"), [h("ul", {}, summary.map((l) => h("li", {}, l))), list],
    r.changed ? [{ label: tr("Apply"), class: "primary", onclick: async () => {
      const done = await api("POST", "/api/tagging-rules/reevaluate", { ...scope, token: r.token });
      toast(tr`Tags re-evaluated on ${n(done.changed)}`);
      await reload("docs", "tags"); render();
    } }] : [], true);
}

function pageHead(title, sub, ...actions) {
  return h("div", { class: "page-head" }, h("div", {}, h("h1", {}, title), sub ? h("div", { class: "sub" }, sub) : null), h("div", { class: "row" }, actions));
}

// ---------- inbox ----------
const INBOX_ALL_SOURCES = { key: "all", label: tr("All sources") };
const INBOX_EMAIL_SOURCE = { key: "email", label: tr("Email") };
const INBOX_UPLOAD_SOURCE = { key: "manual_upload", label: tr("Manual upload") };
const INBOX_UNAVAILABLE_SOURCE = { key: "unavailable_integration", label: tr("Unavailable integration") };
const INBOX_OTHER_SOURCE = { key: "other", label: tr("Other source") };
let inboxView = { org: null, selected: null, reviewing: false, listTop: 0, sourceKey: "all", others: false };

function inboxIntegrationSources(integrations) {
  const labelCounts = new Map([
    INBOX_ALL_SOURCES, INBOX_EMAIL_SOURCE, INBOX_UPLOAD_SOURCE, INBOX_UNAVAILABLE_SOURCE, INBOX_OTHER_SOURCE,
  ].map(({ label }) => [label, 1]));
  for (const i of integrations) {
    if (i.kind !== "email") labelCounts.set(i.name, (labelCounts.get(i.name) || 0) + 1);
  }
  return new Map(integrations.map((i) => {
    if (i.kind === "email") return [i.id, INBOX_EMAIL_SOURCE];
    let label = i.name;
    if (labelCounts.get(label) > 1) {
      // The integration ID also appears in its settings URL and survives renames and reordering.
      do { label += tr` (integration ${i.id})`; } while (labelCounts.has(label));
    }
    return [i.id, { key: `integration:${i.id}`, label }];
  }));
}

function inboxInvoiceSource(doc, integrationSources) {
  const configured = integrationSources.get(doc.integration_id);
  if (configured) return configured;
  if (doc.provider === "email") return INBOX_EMAIL_SOURCE;
  if (doc.integration_id) return INBOX_UNAVAILABLE_SOURCE;
  if (doc.provider === "scan" || doc.provider === "local") return INBOX_UPLOAD_SOURCE;
  return INBOX_OTHER_SOURCE;
}

/** On a small screen the document and the form scroll together. */
const reviewScroller = (pane) => innerWidth > 900 ? $(".review-scroll", pane) || pane : pane;

function restoreInboxReviewScroll(pane, top) {
  // Keep the intended offset across renders while the payment and invoice fields load.
  pane.inboxScrollTarget = top;
  const cancel = () => { delete pane.inboxScrollTarget; };
  pane.addEventListener("scroll", cancel, { once: true });
  $(".payment-review", pane).paymentReady.then(() => {
    pane.removeEventListener("scroll", cancel);
    const target = pane.inboxScrollTarget;
    delete pane.inboxScrollTarget;
    if (pane.isConnected && target !== undefined && pane.scrollTop === 0) pane.scrollTop = target;
  });
}

/** Without an open form (`review`), `open` shows an invoice that somebody has to look at first. */
async function acceptInboxInvoice(d, review, open) {
  const key = `${currentOrg}:${d.id}`;
  if (review?.accepting) return;
  if (review) review.accepting = true;
  try {
    if (review?.complete && !(await review.complete())) return;
    // The open form is saved first. A failed save says why and keeps the invoice in the Inbox.
    if (review?.save && !(await review.save())) return;
    if (!review && S.ui.inboxInvoiceDrafts.has(key)) {
      toast(tr("Open the invoice and save its details before accepting."), true);
      return;
    }
    if (!review && d.missing?.length) {
      toast(tr("Check the values of this invoice, then accept it."));
      return open();
    }
    const payment = paymentDrafts.get(key);
    if (payment?.busy || Object.keys(payment?.changes || {}).length) {
      toast(tr("Save the payment details before accepting."), true);
      return;
    }
    const result = await api("POST", "/api/documents/status", { ids: [d.id], status: "accepted" });
    if (result?.asked?.length) {
      toast(tr("BillCraft may already have this invoice. Open it and compare the documents first."), true);
      S.ui.inboxInvoiceDrafts.delete(key);
      await reload("docs", "state");
      render();
      return;
    }
  } catch (error) {
    if (review) render();
    throw error;
  } finally {
    if (review) review.accepting = false;
  }
  S.ui.inboxInvoiceDrafts.delete(key);
  paymentDrafts.delete(key);
  toast(tr("Accepted"));
  await reload("docs", "state");
  render();
}

const notAnInvoice = (d) => d.email?.check?.verdict === "not_invoice";

/** The documents that seem to be the same invoice. The question is saved in the later one. */
const sameInvoiceIds = (d) => [...new Set([...(d.same_invoice?.with || []),
  ...S.docs.filter((other) => !other.deleted_at && other.same_invoice?.with?.includes(d.id)).map((other) => other.id)])];

/** Says that an invoice costs much more than usual. */
function priceNote(d) {
  const found = d.price_notice;
  if (!found) return null;
  const amount = (value) => money({ amount: value, currency: found.currency });
  return tr`${amount(found.total)} is ${found.percent} % higher than the last ${found.count} invoices of this vendor. Usually it is ${amount(found.usual)}, so this is ${amount(found.difference)} more.`;
}

const REMINDER_LEVELS = { first: tr("First reminder"), second: tr("Second reminder"), third: tr("Third reminder"), fourth: tr("Fourth reminder"), last: tr("Last reminder") };
/** What a payment reminder says, as far as BillCraft could read it. */
const reminderFacts = (r) => [REMINDER_LEVELS[r.level], r.fee && tr`Fee ${r.currency ? exactMoney({ amount: r.fee, currency: r.currency }) : r.fee}`, r.deadline && tr`pay by ${fmtDate(r.deadline)}`].filter(Boolean).join(" · ");
/** Whether a PDF from an email is a payment reminder ("certain") or may be one ("question"). */
function reminderState(d) {
  const check = d.email?.check, found = check?.reminder;
  if (!found || found.rejected || d.status === "accepted" || d.deleted_at) return null;
  if (check.verdict === "not_invoice" && !found.unsure) return "certain";
  return ["not_invoice", "uncertain"].includes(check.verdict) && d.status === "pending" ? "question" : null;
}

/** Why Auto Accept left an invoice in the Inbox. */
function autoAcceptHold(d) {
  const reasons = d.status === "pending" ? d.email?.check?.hold || [] : [];
  return reasons.length ? tr`Not accepted automatically. ${reasons.map(serverText).join(" ")}` : null;
}

/** Offers Auto Accept for a vendor whose last invoices needed no correction. */
function autoAcceptOffer() {
  const vendor = can("editor") && S.vendors.find((known) => known.auto_accept_offer);
  if (!vendor) return null;
  return h("div", { class: "card auto-accept-offer", role: "group", "aria-label": tr("Accept automatically?") },
    h("p", {}, h("b", {}, tr`Accept invoices of ${vendor.name} automatically?`), " ", tr("You accepted the last three without a correction.")),
    h("div", { class: "row" },
      h("button", { type: "button", class: "btn sm primary", onclick: () => autoAcceptDialog(vendor).catch(fail) }, tr("See what changes")),
      h("button", { type: "button", class: "btn sm", title: tr("You can still turn it on under Vendors."), onclick: async () => {
        await api("PATCH", `/api/vendors/${vendor.id}`, { auto_accept_declined: true });
        await reload("vendors");
        render();
      } }, tr("Not now"))));
}

/** What an offer changes. Nothing is turned on before the person confirms it here. */
async function autoAcceptDialog(vendor) {
  const org = currentOrg;
  const offer = await api("GET", `/api/vendors/${vendor.id}/auto-accept-offer`);
  if (org !== currentOrg) return;
  const ibans = offer.new_ibans.map((iban) => ({ iban, tick: h("input", { type: "checkbox", "aria-label": tr`Save ${iban}` }) }));
  const known = vendorIbans(vendor);
  const targets = [...offer.destinations, ...(offer.erp ? [tr("ERP (as a draft)")] : [])].join(", ");
  modal(tr`Accept invoices of ${vendor.name} automatically`, [
    h("p", {}, tr("These three needed no correction:")),
    h("ul", {}, offer.invoices.map((invoice) => h("li", {}, [invoice.number, fmtDate(invoice.date), money({ amount: invoice.total, currency: invoice.currency })].join(" · ")))),
    h("p", {}, tr("From now on, BillCraft accepts new invoices of this vendor from emails and saves what it reads in them, also those that wait in the Inbox now. Nothing is paid by this."),
      targets ? ` ${tr`They go on by themselves to: ${targets}.`}` : null),
    h("p", {}, tr("An invoice still waits for you if something is missing or unclear, if it is much higher than usual, if it shows another IBAN, currency or VAT ID, or if its sender is new.")),
    offer.payment ? h("p", {}, tr`BillCraft also remembers how this vendor is usually paid: ${PAYMENT_METHODS[offer.payment]}.`) : null,
    known.length ? h("p", {}, tr`Known IBANs: ${known.join(", ")}`) : null,
    ibans.length ? h("div", { class: "notice" },
      h("p", {}, tr("These invoices show an IBAN that is not saved for the vendor. Compare it with a source that you trust, then tick it. Invoices with an IBAN that is not saved wait for you.")),
      ibans.map(({ iban, tick }) => h("label", { class: "row" }, tick, h("span", { class: "mono" }, iban)))) : null,
  ], [{ label: tr("Turn on"), class: "primary", onclick: async () => {
    if (org !== currentOrg) throw new Error(tr("The organization changed. Open the vendor again."));
    const added = ibans.filter(({ tick }) => tick.checked).map(({ iban }) => ({ iban, bic: "" }));
    const change = { acceptance: "auto_accepted", expected: { acceptance: "manual_review" } };
    if (added.length) {
      change.other_accounts = [...(vendor.other_accounts || []), ...added];
      Object.assign(change.expected, { iban: vendor.iban || "", other_accounts: vendor.other_accounts || [] });
    }
    if (offer.payment) change.usual_payment = offer.payment;
    try { autoAcceptTaken(vendor.name, await api("PATCH", `/api/vendors/${vendor.id}`, change)); }
    finally { await reload("docs", "vendors", "state"); render(); }
  } }]);
}

/** Says what Auto Accept did with the invoices that already waited. */
function autoAcceptTaken(name, result) {
  const waiting = !result?.waiting ? "" : trn(result.waiting, ". 1 PDF stays in the Inbox, because it is not clear that it is an invoice", ". {0} PDFs stay in the Inbox, because it is not clear that they are invoices", result.waiting);
  const iban = !result?.other_iban ? "" : trn(result.other_iban, ". 1 invoice stays in the Inbox, because its IBAN is not saved for the vendor", ". {0} invoices stay in the Inbox, because their IBAN is not saved for the vendor", result.other_iban);
  const twice = !result?.same_invoice ? "" : trn(result.same_invoice, ". 1 invoice stays in the Inbox, because it may have arrived twice", ". {0} invoices stay in the Inbox, because they may have arrived twice", result.same_invoice);
  const dear = !result?.higher_price ? "" : trn(result.higher_price, ". 1 invoice stays in the Inbox, because it is much higher than usual", ". {0} invoices stay in the Inbox, because they are much higher than usual", result.higher_price);
  const held = !result?.held ? "" : trn(result.held, ". 1 invoice stays in the Inbox, and says there why", ". {0} invoices stay in the Inbox, and say there why", result.held);
  toast(tr`${name}: invoices are accepted automatically from now on${waiting}${iban}${twice}${dear}${held}`);
}

/** After a person corrected an invoice that nobody looked at before. */
function askToStopAutoAccept(d) {
  const vendor = S.vendors.find((known) => known.id === d.vendor_id);
  if (vendor?.acceptance !== "auto_accepted") return;
  modal(tr`Keep accepting invoices of ${vendor.name} automatically?`, h("p", {}, tr("BillCraft accepted this invoice by itself, and you corrected it now. If that happens again, it is safer to review the invoices of this vendor in the Inbox.")), [
    { label: tr("Review them in the Inbox"), class: "primary", onclick: async () => {
      await api("PATCH", `/api/vendors/${vendor.id}`, { acceptance: "manual_review" });
      toast(tr`New invoices of ${vendor.name} wait in the Inbox again`);
      await reload("vendors");
      render();
    } }]);
}

/** Why BillCraft is not sure about a PDF from an email. Nothing for invoices and other sources. */
function mailCheckNote(d) {
  const check = d.email?.check;
  // Only the Inbox is checked.
  if (check?.verdict === "waiting") return d.status === "pending" ? h("span", { class: "small muted" }, tr("Checking if it is an invoice…")) : null;
  const state = reminderState(d);
  if (state === "certain") return h("span", { class: "small" }, h("span", { class: "badge amber" }, tr("Payment reminder")), " ", reminderFacts(check.reminder) || serverText(check.reason));
  if (state === "question") return h("span", { class: "small" }, tr("It may be a payment reminder."), " ", serverText(check.reason));
  if (check?.verdict === "uncertain") return h("span", { class: "small" }, trParts`Not sure if it is an invoice. ${serverText(check.reason)}`, check.remembered ? ` ${serverText(check.remembered)}` : null);
  if (notAnInvoice(d)) return h("span", { class: "small" }, serverText(check.reason));
  const vendor = S.vendors.find((v) => v.id === d.vendor_id);
  const held = autoAcceptHold(d);
  if (held) return h("span", { class: "small" }, held, check.remembered ? ` ${serverText(check.remembered)}` : null);
  const iban = otherIban(vendor, check?.ibans) ? vendorIbans(vendor).length > 1 ? tr`Shows another IBAN than those saved for ${vendor.name}.` : tr`Shows another IBAN than the one saved for ${vendor.name}.` : null;
  return iban || check?.remembered ? h("span", { class: "small" }, [serverText(check?.remembered), iban].filter(Boolean).join(" ")) : null;
}

function readMailsAgain(integration) {
  const since = h("input", { type: "date" });
  modal(tr("Read emails again"), [
    h("p", {}, tr("The next run reads the emails since this date again, also from before the start date of the integration. PDFs that are already saved are not added twice. PDFs that you deleted for good come back. New invoices from vendors with Auto Accept are accepted and exported as usual.")),
    field(tr("Since"), since),
    h("p", { class: "small muted" }, tr("Leave it empty to read all emails since the start date.")),
  ], [{ label: tr("Read again"), class: "primary", onclick: async () => {
    await api("POST", `/api/integrations/${integration.id}/read-again`, { since: since.value });
    toast(tr("The next run reads these emails again"));
    await reload("integrations");
    render();
  } }]);
}

/** Emails that point to an invoice, but brought no file. */
function missedMailList() {
  if (!S.missedMails?.length) return null;
  const why = {
    file: ({ name }) => tr`BillCraft can't read the attached file “${name}”.`,
    image: () => tr("Its image is too small for a scan or belongs to the text."),
    link: () => tr("It has a link to an invoice. BillCraft does not open links from emails."),
    text: () => tr("The invoice may be in the text of the email."),
  };
  const dismiss = async (mail) => {
    await api("POST", `/api/missed-mails/${mail.id}/dismiss`);
    await reload("missedMails");
    render();
  };
  return h("details", { class: "card missed-mails", open: inboxView.missedOpen, ontoggle: (e) => { inboxView.missedOpen = e.target.open; } },
    h("summary", {}, tr`Emails without an invoice file (${S.missedMails.length})`),
    h("p", { class: "small muted" }, tr("These emails point to an invoice, but BillCraft found no file that it can read. Open the email in your mail program and add the invoice with Upload scan.")),
    S.missedMails.map((mail) => h("div", { class: "row" },
      h("div", { class: "missed-mail" },
        h("div", {}, h("b", {}, mail.from_name || mail.from_address || tr("Unknown sender")), ` · ${mail.subject || tr("No subject")}`),
        h("div", { class: "small muted" }, [fmtDate(mail.date), mail.from_name && mail.from_address, why[mail.reason.kind](mail.reason)].filter(Boolean).join(" · "))),
      only("editor", h("button", { type: "button", class: "btn sm", "aria-label": tr`Dismiss ${mail.subject || tr("email")}`, onclick: () => dismiss(mail).catch(fail) }, tr("Dismiss"))))));
}

function inboxPage() {
  const pending = S.docs.filter((d) => !d.deleted_at && d.status === "pending");
  if (inboxView.org !== currentOrg) {
    inboxView = { org: currentOrg, selected: null, reviewing: false, listTop: 0, sourceKey: "all", others: false };
  }
  const integrationSources = inboxIntegrationSources(S.integrations);
  const options = new Map();
  for (const { key, label } of [INBOX_ALL_SOURCES, INBOX_EMAIL_SOURCE, INBOX_UPLOAD_SOURCE, ...integrationSources.values()]) {
    options.set(key, label);
  }
  const sources = new Map(pending.map((d) => [d.id, inboxInvoiceSource(d, integrationSources)]));
  for (const { key, label } of sources.values()) options.set(key, label);
  if (!options.has(inboxView.sourceKey)) inboxView.sourceKey = "all";
  const fromSource = inboxView.sourceKey === "all" ? pending : pending.filter((d) => sources.get(d.id).key === inboxView.sourceKey);
  // PDFs from emails that are probably no invoices, such as terms and conditions.
  const others = fromSource.filter(notAnInvoice);
  const visible = inboxView.others ? others : fromSource.filter((d) => !notAnInvoice(d));
  const selected = visible.find((d) => d.id === inboxView.selected);
  if (!selected) {
    inboxView.selected = null;
    inboxView.reviewing = false;
  }
  const reviewing = inboxView.reviewing && selected;
  const selectedReview = {};
  const openInvoice = (doc, sourceKey = inboxView.sourceKey) => {
    if (inboxView.reviewing && inboxView.selected === doc.id) {
      $(".inbox-back")?.focus({ preventScroll: true });
      return;
    }
    if (selectedReview.retainDraft?.() === false) return;
    if (inboxView.uploadedId === doc.id) inboxView.uploadedId = null;
    inboxView.sourceKey = sourceKey;
    inboxView.others = notAnInvoice(doc);
    inboxView.selected = doc.id;
    inboxView.reviewing = true;
    render();
    $(".inbox-back")?.focus({ preventScroll: true });
  };
  const uploaded = pending.find((d) => d.id === inboxView.uploadedId);
  const showUploaded = uploaded && !visible.includes(uploaded);
  const main = h("main", { class: "main inbox" + (reviewing ? " inbox-review-open" : "") });
  const scanInput = h("input", { type: "file", accept: "application/pdf,image/png,image/jpeg,.pdf,.png,.jpg,.jpeg,text/xml,application/xml,.xml", hidden: true, onchange: async () => {
    const file = scanInput.files[0];
    if (!file) return;
    const org = currentOrg;
    const upload = new FormData();
    upload.append("file", file);
    try {
      const result = await api("POST", "/api/documents/upload?mode=scan", upload);
      if (currentOrg !== org) return;
      toast(result.duplicate ? tr("This scan was already uploaded.") : tr("Scan uploaded."));
      await reload("docs", "vendors", "state");
      if (currentOrg !== org) return;
      if (!result.duplicate && inboxView.org === org) inboxView.uploadedId = result.id;
      render();
    } catch (error) {
      fail(error);
    } finally {
      scanInput.value = "";
    }
  } });
  main.append(scanInput);
  const sourceFilter = sel(inboxView.sourceKey, [...options], {
    class: "inbox-source-filter",
    onchange: (e) => {
      // Changing the filter rerenders the review pane, even when the invoice stays visible.
      if (selectedReview.retainDraft?.() === false) {
        e.target.value = inboxView.sourceKey;
        return;
      }
      inboxView.sourceKey = e.target.value;
      render();
      $(".inbox-source-filter")?.focus({ preventScroll: true });
    },
  });
  const heading = pageHead(tr("Inbox"), null,
    h("label", { class: "inbox-source-control" }, h("span", {}, tr("Source")), sourceFilter),
    only("editor", h("button", { class: "btn", onclick: () => scanInput.click() }, tr("Upload scan"))),
    showUploaded ? h("button", { class: "btn", onclick: () => openInvoice(uploaded, sources.get(uploaded.id).key) }, tr("Review uploaded scan")) : null,
    only("editor", h("button", { class: "btn", disabled: S.state.running, onclick: () => { const ids = S.integrations.filter((i) => i.kind === "email").map((i) => i.id); if (!ids.length) { toast(tr("Connect an email integration first"), true); return; } startRun("force", ids); } }, tr("Run email integrations"))));
  $("h1", heading).tabIndex = -1;
  main.append(heading);
  const body = h("div", { class: "page-body inbox-body" }, autoAcceptOffer());
  main.append(body);
  const missed = reviewing ? null : missedMailList();
  if (missed) body.append(missed);
  if (!pending.length) {
    const hasEmail = S.integrations.some((i) => i.kind === "email");
    body.append(h("div", { class: "card empty" }, h("h3", {}, tr("Inbox is empty")), h("div", {}, hasEmail ? tr("Run your email integrations to check for new documents.") : tr("Connect an email integration to collect documents from your inbox.")),
      hasEmail || !may("integrations:change") ? null : h("div", { style: "margin-top:12px" }, h("button", { class: "btn primary", onclick: newEmailIntegration }, tr("Add email integration")))));
    return main;
  }
  if (others.length || inboxView.others) {
    const view = (isOthers, label, count) => h("button", { class: inboxView.others === isOthers ? "on" : "", "aria-pressed": String(inboxView.others === isOthers), onclick: () => {
      if (inboxView.others === isOthers || selectedReview.retainDraft?.() === false) return;
      inboxView.others = isOthers;
      render();
      $(".inbox-views .on")?.focus({ preventScroll: true });
    } }, `${label} (${count})`);
    body.append(h("div", { class: "seg inbox-views", role: "group", "aria-label": tr("Inbox view") },
      view(false, tr("To review"), fromSource.length - others.length), view(true, tr("Probably not an invoice"), others.length)));
  }
  if (!visible.length) {
    body.append(h("div", { class: "card empty" }, h("h3", {}, inboxView.others ? tr("No PDFs here") : others.length ? tr("No invoices to review") : tr("No invoices from this source"))));
    return main;
  }
  const groups = Object.create(null);
  for (const d of visible) (groups[d.vendor_id || "unassigned"] ||= []).push(d);
  const split = h("div", { class: "inbox-split" });
  const left = h("section", { class: "inbox-list", "aria-label": tr("Pending invoices"), tabindex: 0, "data-org": currentOrg,
    onscroll: () => {
      if (left.clientHeight && left.dataset.org === inboxView.org) inboxView.listTop = left.scrollTop;
    } });
  const ignore = async (d) => {
    const key = `${currentOrg}:${d.id}`;
    await api("POST", "/api/documents/status", { ids: [d.id], status: "ignored" });
    S.ui.inboxInvoiceDrafts.delete(key);
    paymentDrafts.delete(key);
    await reload("docs", "state");
    render();
  };
  const isInvoice = async (d) => {
    if (selected === d && selectedReview.retainDraft?.() === false) return;
    const { remembered } = await api("POST", `/api/documents/${d.id}/is-invoice`) || {};
    const vendor = S.vendors.find((v) => v.id === d.vendor_id);
    toast([notAnInvoice(d) ? tr("Moved to the invoices to review.") : tr("Saved as an invoice."),
      remembered && vendor ? tr`BillCraft remembers this for ${vendor.name}.` : null].filter(Boolean).join(" "));
    await reload("docs", "state", "vendors");
    render();
  };
  const isReminder = async (d) => {
    if (selected === d && selectedReview.retainDraft?.() === false) return;
    await answerReminder(d.id, { is_reminder: true }, tr("Saved as a payment reminder. It is listed under Open Issues."));
    await reload("docs", "state");
    render();
  };
  split.append(left); body.append(split);
  for (const [vid, docs] of Object.entries(groups)) {
    const vendor = S.vendors.find((v) => v.id === vid);
    const name = vendor?.name || tr("Unassigned");
    const hasEmail = docs.some((d) => sources.get(d.id).key === INBOX_EMAIL_SOURCE.key);
    const setMode = (mode, label) => {
      const autoAccept = mode === "auto_accepted";
      const org = currentOrg;
      const apply = async () => {
        if (currentOrg !== org) return;
        const result = await api("PATCH", `/api/vendors/${vendor.id}`, { acceptance: mode });
        if (autoAccept) autoAcceptTaken(name, result);
        else toast(tr`${name} will be ignored`);
        await reload("docs", "vendors", "state");
        render();
      };
      const hidden = pending.some((d) => d.vendor_id === vendor.id && !visible.includes(d));
      if (inboxView.sourceKey === "all" && !hidden) return apply();
      const scope = autoAccept
        ? tr`This will accept all pending invoices for ${name}, including those not shown here. PDFs from emails that BillCraft is not sure about stay in the Inbox, and so do invoices with something missing or unusual, such as an IBAN that is not saved. Future email invoices from ${name} will be accepted automatically.`
        : tr`This will ignore all pending documents for ${name}, including those not shown here. Future emails from ${name} will be ignored.`;
      confirmBox(label, scope + (autoAccept ? ` ${tr("Accepted invoices are queued for automatic export where configured.")}` : ""), label, apply);
    };
    const block = h("div", { class: "vendor-block" });
    const vendorActions = vendor && hasEmail && can("editor") ? h("button", { type: "button", class: "icon-btn vendor-menu", title: tr`Rules for ${name}`, "aria-label": tr`Rules for ${name}`, "aria-haspopup": "true", onclick: (e) => {
      e.stopPropagation();
      const item = (label, mode, danger) => h("button", { type: "button", class: "mi" + (danger ? " danger" : ""), onclick: () => { close(); return setMode(mode, label); } }, label);
      const close = popup(e.currentTarget, [h("div", { class: "mh" }, name),
        inboxView.others ? null : item(tr("Enable Auto Accept"), "auto_accepted"), item(tr("Always Ignore"), "ignored", true)]);
    } }, "⋯") : null;
    for (const d of docs) {
      const on = selected === d;
      const open = () => openInvoice(d);
      const number = d.invoice_id || d.metadata?.file_name;
      block.append(h("div", { class: "row inbox-row" + (on ? " selected" : ""), onclick: open },
        h("button", { type: "button", class: "inbox-open", "aria-current": on ? "true" : null, onclick: (e) => { e.stopPropagation(); open(); } },
          h("span", { class: "inbox-line" }, h("b", {}, vendor?.name || d.vendor || d.email?.from_name || tr("Unknown vendor")), h("span", { class: "inbox-amount" }, money(d))),
          vendor || !d.email?.subject ? null : h("span", { class: "small" }, d.email.subject),
          h("span", { class: "small muted" }, [number, fmtDate(d.date), sources.get(d.id).label, !vendor && d.email?.from_address].filter(Boolean).join(" · ")),
          sameInvoiceIds(d).length ? h("span", { class: "small" }, tr("May be the same invoice as another document.")) : null,
          autoAcceptHold(d) ? h("span", { class: "small" }, autoAcceptHold(d)) : null,
          priceNote(d) ? h("span", { class: "small" }, priceNote(d)) : null,
          mailCheckNote(d)),
        d === docs[0] ? vendorActions : null,
        // An open invoice has these buttons in its form.
        reviewing || !can("editor") ? null : [inboxView.others ? h("button", { class: "btn sm", onclick: (e) => { e.stopPropagation(); return isInvoice(d); } }, tr("It is an invoice")) : null,
          reminderState(d) === "question" ? h("button", { class: "btn sm", onclick: (e) => { e.stopPropagation(); return isReminder(d); } }, tr("It is a payment reminder")) : null,
          h("button", { class: "btn sm", onclick: (e) => { e.stopPropagation(); return ignore(d); } }, tr("Ignore")),
          inboxView.others ? null : h("button", { class: "btn sm primary", onclick: (e) => { e.stopPropagation(); return acceptInboxInvoice(d, null, open); } }, tr("Accept"))]));
    }
    left.append(block);
  }
  if (reviewing) {
    const close = h("button", { type: "button", class: "btn sm inbox-back", "aria-label": tr("Back to Inbox"), onclick: () => {
      if (!selectedReview.retainDraft()) return;
      inboxView.reviewing = false;
      render();
    } }, tr("Close"));
    const pane = docPane(selected, {
      close,
      before: [h("button", { class: "btn", onclick: () => ignore(selected) }, tr("Ignore")),
        inboxView.others ? h("button", { class: "btn", onclick: () => isInvoice(selected) }, tr("It is an invoice")) : null,
        inboxView.others && reminderState(selected) !== "certain" ? h("button", { class: "btn", onclick: () => isReminder(selected) }, tr("It is a payment reminder")) : null],
      confirm: selected.email?.check?.verdict === "uncertain" ? h("div", { class: "row" }, h("button", { class: "btn sm", onclick: () => isInvoice(selected) }, tr("It is an invoice")),
        h("button", { class: "btn sm", onclick: () => isReminder(selected) }, tr("It is a payment reminder"))) : null,
      accept: reminderState(selected) === "certain" ? null : h("button", { class: "btn primary", onclick: () => acceptInboxInvoice(selected, selectedReview) }, tr("Accept")),
    }, selectedReview, sources.get(selected.id).label);
    pane.setAttribute("aria-label", tr("Invoice review"));
    split.append(h("section", { class: "inbox-review", "data-invoice": selected.id, "data-org": currentOrg }, pane));
  }
  return main;
}

// ---------- collect ----------
async function startRun(mode, only) {
  S.ui.vncHidden = false;
  try {
    await api("POST", "/api/run", { mode, only: only || null });
    toast(mode === "ready" ? tr("Collecting from integrations that are ready") : tr("Collecting started"));
    await reload("state", "run");
    if (!(only && only.length === 1 && parts()[0] === "integration")) location.hash = "#/collect";
    render();
  } catch (e) { fail(e); }
}
const STATUS_TEXT = {
  sign_in: ["amber pulse", tr("Waiting for you to sign in")], checking: ["green pulse", tr("Checking sign-in")], collecting: ["green pulse", tr("Collecting invoices")],
  options: ["green pulse", tr("Loading choices")], choosing: ["amber pulse", tr("Waiting for you to choose")],
  queued: ["", tr("Up next")], done: ["green", tr("Done")], failed: ["red", tr("Failed")], stopped: ["", tr("Stopped")], skipped: ["", tr("Skipped")],
};
function itemText(it) {
  if (it.status === "choosing" && it.prompt) return tr`Waiting for you to choose a value for ${it.prompt.title}`;
  if (it.status === "collecting") return it.found ? trn(it.found, "{0} invoice found", "{0} invoices found", it.found) : tr("Collecting invoices");
  if (it.status === "done" && it.reason) return serverText(it.reason);
  if (it.status === "done") return it.new ? trn(it.new, "{0} new invoice", "{0} new invoices", it.new) : tr("No new invoices");
  if (it.status === "failed") return it.reason ? tr`Failed: ${serverText(it.reason)}` : tr("Failed");
  if (it.status === "skipped") return serverText(it.reason) || tr("Skipped");
  return (STATUS_TEXT[it.status] || ["", it.status])[1];
}

// Everything that needs a person. The server calculates it from current facts on every request.
const ISSUE_KINDS = {
  overdue: [tr("Overdue"), "red"], partly_paid: [tr("Partly paid"), "amber"], not_due: [tr("Not due yet"), ""], no_due_date: [tr("Unpaid without a due date"), "amber"],
  overpaid: [tr("Overpaid"), "amber"], payment_reminder: [tr("Payment reminder"), "red"], payment_unknown: [tr("Payment unknown"), "amber"], type_question: [tr("Invoice or credit note?"), "amber"], same_invoice: [tr("Same invoice twice?"), "amber"], higher_price: [tr("Higher than usual"), "amber"], missing_tag: [tr("Missing tag"), "amber"], missing_pdf: [tr("Missing PDF"), "red"], missing_total: [tr("No total"), "amber"], missing_invoice: [tr("Missing invoice"), "amber"],
  export_failed: [tr("Export failed"), "red"], monthly_export: [tr("Monthly export"), "amber"], erp_sync: [tr("ERP record"), "amber"], vendor_sync: [tr("Vendor in the ERP"), "amber"], erp_key: [tr("ERP key expires"), "red"], bank_data: [tr("Bank data"), "amber"], collection: [tr("Collecting"), "red"], plugin_missing: [tr("Plugin not installed"), "red"], backup: [tr("Backup"), "red"],
};
const ISSUE_SHOW = [["open", tr("Open")], ["acknowledged", tr("Acknowledged")], ["ignored", tr("Ignored")], ["", tr("All")]];

function attentionPage() {
  const org = currentOrg;
  if (S.ui.attention?.org !== org) S.ui.attention = { org, kind: "", tag: "", month: "", show: "open", data: null };
  const view = S.ui.attention;
  const body = h("div", { class: "page-body" }, h("p", { class: "muted" }, tr("Loading…")));
  const active = () => org === currentOrg && body.isConnected;
  const show = (data) => { view.data = data; body.replaceChildren(...issueList(data, view, { redraw: () => show(view.data), decide, reload: load })); };
  const load = async () => {
    try {
      const data = await api("GET", "/api/attention");
      if (!active()) return;
      // A link can lead to an issue that somebody has acknowledged meanwhile.
      const wanted = data.issues.find((issue) => issue.id === openedEntry("issues"));
      if (wanted) view.show = wanted.state;
      show(data);
      showOpened("issues", body, tr("This issue is already solved"));
    } catch (error) { if (active()) body.replaceChildren(h("p", { class: "notice", role: "alert" }, error.message)); }
  };
  const decide = async (issue, action, reason = "") => {
    try {
      const data = await api("POST", "/api/attention/decisions", { issue: issue.id, facts: issue.facts, action, reason });
      if (active()) show(data);
    } catch (error) { fail(error); await load(); }
  };
  if (view.data) show(view.data);
  queueMicrotask(load);
  const checkOlder = async (event) => {
    event.target.disabled = true;
    try {
      const found = await api("POST", "/api/documents/check-types");
      toast(typeCheckSummary(found));
      await reload("docs");
      await load();
    } catch (error) { fail(error); } finally { event.target.disabled = false; }
  };
  return h("main", { class: "main" }, pageHead(tr("Open Issues"), tr("Unpaid invoices, missing data and failures that need a person."),
    only("editor", bookingExportButtons()), only("editor", h("button", { class: "btn", title: tr("New documents are checked by themselves. This checks the ones from before."), onclick: checkOlder }, tr("Check older documents for credit notes")))), body);
}

// Administrators also find these next to the settings of the destination.
const bookingExportButtons = () => S.destinations.filter((d) => d.booking && d.enabled)
  .map((d) => h("button", { class: "btn", onclick: () => bookingDialog(d) }, tr`Export month to ${d.name || d.type}`));

function typeCheckSummary({ checked, questions, unread }) {
  return [checked ? `${trn(checked, "{0} document checked", "{0} documents checked", checked)}, ${trn(questions, "{0} may be a credit note", "{0} may be credit notes", questions)}` : tr("There is nothing left to check"),
    unread ? trn(unread, "{0} document could not be read completely", "{0} documents could not be read completely", unread) : null].filter(Boolean).join(". ");
}

function issueList(data, view, { redraw, decide, reload }) {
  const { issues, totals, payments } = data;
  const tags = new Map(issues.flatMap((issue) => issue.tags.map((tag) => [tag.id, tag.name])));
  const months = [...new Set(issues.flatMap((issue) => issue.months))].sort().reverse();
  const choose = (key, label, options) => {
    if (!options.some(([value]) => value === view[key])) view[key] = options[0][0];
    return sel(view[key], options, { "aria-label": label, onchange: (event) => { view[key] = event.target.value; redraw(); } });
  };
  const kinds = Object.keys(ISSUE_KINDS).filter((kind) => issues.some((issue) => issue.kind === kind));
  const filters = h("div", { class: "row", style: "flex-wrap:wrap;margin-bottom:12px" },
    choose("show", tr("State"), ISSUE_SHOW),
    choose("kind", tr("Kind"), [["", tr("Every kind")], ...kinds.map((kind) => [kind, ISSUE_KINDS[kind][0]])]),
    choose("tag", tr("Tag"), [["", tr("Every tag")], ...[...tags].sort((a, b) => a[1].localeCompare(b[1]))]),
    choose("month", tr("Booking month"), [["", tr("Every booking month")], ...months.map((month) => [month, month])]));
  const shown = issues.filter((issue) => (!view.show || issue.state === view.show) && (!view.kind || issue.kind === view.kind)
    && (!view.tag || issue.tags.some((tag) => tag.id === view.tag)) && (!view.month || issue.months.includes(view.month)));
  const groups = Object.entries(ISSUE_KINDS).map(([kind, [label, color]]) => {
    const rows = shown.filter((issue) => issue.kind === kind);
    return rows.length ? h("section", { style: "margin-bottom:16px" }, h("div", { class: "section-title" }, label, " ", h("span", { class: `badge ${color}` }, rows.length),
        kind === "missing_total" && can("editor") ? h("button", { class: "btn sm", style: "margin-left:8px", onclick: () => fillTotals(reload) }, tr("Fill in totals")) : null),
      h("div", { class: "rows" }, rows.map((issue) => issueRow(issue, decide, reload)))) : null;
  });
  return [
    payments ? h("p", {}, trn(payments.settled, "{0} invoice is paid, {1} open, and {2} unknown.", "{0} invoices are paid, {1} open, and {2} unknown.", payments.settled, payments.open, payments.unknown),
      payments.not_in_erp ? h("span", { class: "muted" }, " ", trn(payments.not_in_erp, "{0} invoice has no ERP record, so nothing is known about a payment.", "{0} invoices have no ERP record, so nothing is known about a payment.", payments.not_in_erp)) : null)
      : h("p", { class: "muted" }, trParts`Payments are unknown, because no ERP bank account is selected. ${only("admin", h("a", { href: "#/settings/erp-bank" }, tr("Open bank data")))}`),
    data.bank_data_old ? h("p", { class: "notice" }, tr("The bank data is not recent, so newer payments may be missing here.")) : null,
    totals.length ? h("div", { class: "chips", style: "margin-bottom:12px" }, totals.map((total) => h("span", { class: "pill" }, `${ISSUE_KINDS[total.kind][0]}: ${exactMoney(total.amount)} (${total.count})`))) : null,
    filters,
    shown.length ? null : h("div", { class: "card empty" }, h("h3", {}, issues.length ? tr("Nothing matches these filters") : tr("Nothing needs your attention"))),
    ...groups,
  ].filter(Boolean);
}

// ---------- payment files ----------
// One file for the bank with a transfer for each chosen invoice. The server checks everything again
// when it creates the file.
const PAIN_VERSIONS = [["pain.001.001.09", tr("pain.001.001.09 (from 2019)")], ["pain.001.001.03", tr("pain.001.001.03 (from 2009)")]];
const inCents = (amount) => Math.round(Number(amount) * 100);
const euros = (cents) => `${(cents / 100).toLocaleString(locale, { minimumFractionDigits: 2, maximumFractionDigits: 2 })} EUR`;
/** The discount still counts on the execution date. Dates as text compare like dates. */
const discountOn = (row, day) => Boolean(row.discount && day && day <= row.discount.until);
/** When the payee has the money at the latest. Bank holidays are left out. */
const nextWeekday = (day) => {
  const date = new Date(`${day}T00:00:00Z`);
  do date.setUTCDate(date.getUTCDate() + 1); while ([0, 6].includes(date.getUTCDay()));
  return date.toISOString().slice(0, 10);
};
/** What a chosen invoice costs: with the cash discount, unless the person refused it or it is too late. */
const paysReduced = (row, view) => discountOn(row, view.day) && !view.full.has(row.id);
const amountOf = (row, view) => paysReduced(row, view) ? row.discount.amount : row.transfer.amount;
/** Nothing about the invoice needs a look, so "Choose all" takes it. */
const isPlain = (row) => !row.problems.length && !row.files.length && !row.notes.some((note) => note.check);

function paymentsPage() {
  const org = currentOrg;
  if (S.ui.payments?.org !== org) S.ui.payments = { org, chosen: new Set(), full: new Set(), account: "", day: "", problem: "", data: null };
  const view = S.ui.payments;
  const body = h("div", { class: "page-body" }, h("p", { class: "muted" }, tr("Loading…")));
  const active = () => org === currentOrg && body.isConnected;
  const show = (data) => {
    view.data = data;
    const usable = new Set(data.rows.filter((row) => !row.problems.length).map((row) => row.id));
    for (const id of view.chosen) if (!usable.has(id)) view.chosen.delete(id);
    if (!data.accounts.some((account) => account.iban === view.account)) view.account = data.accounts[0]?.iban || "";
    if (!view.day || view.day < data.earliest) view.day = data.earliest;
    // A choice draws the list again. The keyboard stays where it was, and so does a table that scrolls on a phone.
    const label = body.contains(document.activeElement) && document.activeElement.getAttribute("aria-label");
    const left = $(".payment-table-scroll", body)?.scrollLeft;
    body.replaceChildren(...paymentsView(data, view, { redraw: () => show(view.data), reload: load }));
    if (left) $(".payment-table-scroll", body).scrollLeft = left;
    if (label) [...body.querySelectorAll("[aria-label]")].find((element) => element.getAttribute("aria-label") === label)?.focus({ preventScroll: true });
  };
  const load = async () => {
    try {
      const data = await api("GET", "/api/payment-files");
      if (active()) show(data);
    } catch (error) { if (active()) body.replaceChildren(h("p", { class: "notice", role: "alert" }, error.message)); }
  };
  if (view.data) show(view.data);
  queueMicrotask(load);
  return h("main", { class: "main" }, pageHead(tr("Pay Invoices"), tr("One file with several transfers for your bank. You approve it there. BillCraft never pays by itself.")), body);
}

function paymentsView(data, view, { redraw, reload }) {
  const open = data.rows.filter((row) => !row.problems.length), left = data.rows.filter((row) => row.problems.length);
  const chosen = open.filter((row) => view.chosen.has(row.id));
  const name = (row) => [row.vendor || tr("Unknown Vendor"), row.number].filter(Boolean).join(" ");
  const invoiceLink = (row) => h("button", { type: "button", class: "source-link", "aria-label": tr`Open ${name(row)}`, onclick: () => {
    S.ui.selected = row.id; S.ui.scope = null;
    goToInvoices({ search: row.number, period: "all", vendor: "", integration: "", tagFilter: [], tagMode: "all", missing: "" });
  } }, tr("Open invoice"));
  const invoice = (row) => h("td", {}, h("b", {}, row.vendor || tr("Unknown Vendor")), h("div", { class: "small muted" }, [row.number, fmtDate(row.date)].filter(Boolean).join(" · ")), invoiceLink(row));
  const deadline = (row) => {
    const reduced = discountOn(row, data.earliest);
    const late = row.due && row.due < data.today;
    return h("td", {}, reduced ? h("div", {}, h("b", {}, fmtDate(row.discount.until)), h("div", { class: "small muted" }, tr("for the cash discount"))) : null,
      row.due ? h("div", { class: reduced ? "small muted" : "" }, reduced ? tr`Due ${fmtDate(row.due)}` : fmtDate(row.due), late ? [" ", h("span", { class: "badge red" }, tr("Overdue"))] : null)
        : reduced ? null : h("span", { class: "muted" }, tr("No due date")));
  };
  const amount = (row) => {
    if (!row.discount) return h("td", { class: "pay-amount" }, euros(inCents(row.transfer.amount)));
    if (!discountOn(row, view.day)) {
      return h("td", { class: "pay-amount" }, euros(inCents(row.transfer.amount)), h("div", { class: "small muted" }, tr`The cash discount ended or ends before the execution date (${fmtDate(row.discount.until)}).`));
    }
    const less = euros(inCents(row.discount.amount)), whole = euros(inCents(row.transfer.amount));
    return h("td", { class: "pay-amount" }, sel(paysReduced(row, view) ? "reduced" : "full", [["reduced", tr`${less} with cash discount`], ["full", tr`${whole} in full`]], {
      "aria-label": tr`Amount for ${name(row)}`, onchange: (event) => { if (event.target.value === "full") view.full.add(row.id); else view.full.delete(row.id); redraw(); } }),
      paysReduced(row, view) && nextWeekday(view.day) > row.discount.until ? h("div", { class: "small muted" }, tr("The payee can get the money after the last day of the discount.")) : null);
  };
  const entry = (row) => h("tr", { class: view.chosen.has(row.id) ? "chosen" : "" },
    h("td", {}, h("input", { type: "checkbox", "aria-label": tr`Pay ${name(row)}`, checked: view.chosen.has(row.id),
      onchange: (event) => { if (event.target.checked) view.chosen.add(row.id); else view.chosen.delete(row.id); redraw(); } })),
    invoice(row), deadline(row),
    h("td", {}, row.transfer.payee, h("div", { class: "small mono" }, printIban(row.transfer.iban)), h("div", { class: "small muted" }, row.transfer.reference || row.transfer.remittance || tr("No reference")),
      row.files.map((file) => h("div", {}, h("span", { class: "badge amber" }, tr`In a file from ${fmtDate(file.created_on)}`))),
      row.notes.map((note) => h("div", { class: note.check ? "notice small" : "small muted" }, serverText(note.text)))),
    amount(row));
  const plain = open.filter(isPlain);
  const all = h("input", { type: "checkbox", "aria-label": tr("Choose all without an open question"), title: tr("Choose all without an open question"), disabled: !plain.length,
    checked: plain.length > 0 && plain.every((row) => view.chosen.has(row.id)), indeterminate: chosen.length > 0 && !plain.every((row) => view.chosen.has(row.id)),
    onchange: (event) => { view.chosen.clear(); if (event.target.checked) for (const row of plain) view.chosen.add(row.id); redraw(); } });
  const total = chosen.reduce((sum, row) => sum + inCents(amountOf(row, view)), 0);
  const saved = chosen.reduce((sum, row) => sum + inCents(row.transfer.amount) - inCents(amountOf(row, view)), 0);
  const edit = () => paymentAccountsDialog(data, reload);
  const create = async (order, close) => {
    try {
      const made = await api("POST", "/api/payment-files", order);
      view.chosen.clear();
      await reload();
      await downloadPaymentFile(made);
      toast(tr("File created. Upload it to your bank and approve it there."));
    } catch (error) {
      // The list has to show what changed, so the dialog with the old values closes.
      close();
      view.problem = error.message;
      await reload();
    }
  };
  // What a person should look at once more, in the order of the list.
  const checks = chosen.flatMap((row) => [...row.files.map((file) => tr`${name(row)} is already in the file from ${fmtDate(file.created_on)}. Pay it again only if that file was not uploaded.`),
    ...row.notes.filter((note) => note.check).map((note) => `${name(row)}: ${serverText(note.text)}`)]);
  // Without an answer from the ERP, only the person can know whether an invoice is paid already.
  const unknown = (rows) => rows.some((row) => row.status === "unknown") ? h("p", { class: "muted small" }, tr("BillCraft does not know whether all of these invoices are still unpaid. Check it before you pay.")) : null;
  const confirmed = h("input", { type: "checkbox" });
  const ask = () => {
    view.problem = "";
    // The list can change behind the dialog, but the file has what the dialog says.
    const order = { account: view.account, execute_on: view.day, items: chosen.map((row) => ({ document: row.id, iban: row.transfer.iban, payee: row.transfer.payee,
      amount: amountOf(row, view), discount: paysReduced(row, view), files: row.files.map((file) => file.id), checked: row.notes.filter((note) => note.check).map((note) => note.text) })) };
    modal(tr("Create the payment file?"), [
    h("p", {}, h("b", {}, trn(chosen.length, "{0} invoice, {1}", "{0} invoices, {1}", chosen.length, euros(total))), h("br"), tr`From ${printIban(view.account)} on ${fmtDate(view.day)}`),
    checks.map((text) => h("p", { class: "notice small" }, text)), unknown(chosen),
    checks.length ? h("label", { class: "check" }, confirmed, " ", tr("I checked these invoices")) : null,
    h("p", { class: "muted small" }, tr("The file is only saved and downloaded. No invoice counts as paid until the ERP reports the payment."))],
  [{ label: tr("Create file"), class: "primary", pending: tr("Creating…"), confirm: checks.length ? confirmed : null, onclick: (close) => create(order, close) }]);
  };
  const account = data.accounts.length ? h("div", { class: "pay-order" },
    field(tr("Pay from"), h("div", { class: "row" }, sel(view.account, data.accounts.map((own) => [own.iban, `${own.holder} · ${printIban(own.iban)}`]), { "aria-label": tr("Pay from"), onchange: (event) => { view.account = event.target.value; } }),
      h("button", { type: "button", class: "btn", onclick: edit }, tr("Edit accounts")))),
    field(tr("Execution date"), h("input", { type: "date", value: view.day, min: data.earliest, max: data.latest, "aria-label": tr("Execution date"), onchange: (event) => { view.day = event.target.value; redraw(); } }),
      tr("The payee gets the money up to one bank working day later.")))
    : h("div", { class: "notice" }, h("p", {}, tr("Add the bank account that pays first.")), h("button", { type: "button", class: "btn sm", onclick: edit }, tr("Add bank account")));
  return [view.problem ? h("p", { class: "notice", role: "alert" }, view.problem) : null, account,
    open.length ? h("div", { class: "payment-table-scroll" }, h("table", { class: "payment-table pay-table" },
      h("thead", {}, h("tr", {}, h("th", {}, all), h("th", {}, tr("Invoice")), h("th", {}, tr("Next deadline")), h("th", {}, tr("Payee")), h("th", {}, tr("Amount")))),
      h("tbody", {}, open.map(entry))))
      : h("div", { class: "card empty" }, h("h3", {}, tr("No invoice to transfer")), h("p", { class: "muted" }, tr("Accepted invoices that are paid by transfer appear here until the ERP reports them as paid."))),
    open.length ? h("div", { class: "pay-bar", role: "status" }, h("div", {}, h("b", {}, trn(chosen.length, "{0} invoice, {1}", "{0} invoices, {1}", chosen.length, euros(total))),
      saved ? h("div", { class: "small muted" }, tr`${euros(saved)} less with cash discounts`) : null),
      h("button", { type: "button", class: "btn primary", disabled: !chosen.length || !view.account || !view.day, onclick: ask }, tr("Create file"))) : null,
    unknown(open),
    left.length ? h("section", { class: "pay-left" }, h("div", { class: "section-title" }, tr("Left out"), " ", h("span", { class: "badge amber" }, left.length)),
      h("div", { class: "rows" }, left.map((row) => h("div", { class: "rowi" }, h("div", { style: "flex:1;min-width:0" }, h("b", {}, name(row)), h("div", { class: "small" }, row.problems.map(serverText).join(" "))), h("span", { class: "muted small" }, money({ amount: row.total, currency: row.currency })), invoiceLink(row))))) : null,
    data.undecided ? h("p", { class: "muted small" }, trn(data.undecided, "{0} accepted invoice does not say how it is paid, so it is not listed here. Choose “Transfer” in the invoice to pay it.", "{0} accepted invoices do not say how they are paid, so they are not listed here. Choose “Transfer” in an invoice to pay it.", data.undecided)) : null,
    data.files.length ? h("section", { class: "pay-files" }, h("div", { class: "section-title" }, tr("Created files")), h("div", { class: "rows" }, data.files.map((file) => paymentFileRow(file, reload)))) : null,
  ].filter(Boolean);
}

function paymentFileRow(file, reload) {
  const count = file.payments.length;
  const back = () => confirmBox(tr("Take this file back?"), tr("Do this only if the file was not uploaded to the bank, or if it was deleted there. Its invoices can then be paid with another file."), tr("Take back"),
    async () => { await api("POST", `/api/payment-files/${file.id}/take-back`); await reload(); });
  return h("div", { class: "rowi" }, h("div", { style: "flex:1;min-width:0" },
    h("b", {}, trn(count, "{0} invoice, {1}", "{0} invoices, {1}", count, euros(inCents(file.total)))), " ", file.taken_back_at ? h("span", { class: "badge" }, tr("Taken back")) : null,
    h("div", { class: "small muted" }, [tr`Created ${fmtDate(file.created_on)}`, file.created_by, tr`From ${printIban(file.account.iban)} on ${fmtDate(file.execute_on)}`].filter(Boolean).join(" · ")),
    h("details", {}, h("summary", { class: "small" }, tr("Show invoices")), h("ul", { class: "small" }, file.payments.map((payment) => h("li", {}, `${[payment.vendor, payment.number].filter(Boolean).join(" ")} · ${euros(inCents(payment.transfer.amount))} · ${printIban(payment.transfer.iban)}`, payment.discount ? ` · ${tr("with cash discount")}` : ""))))),
  file.taken_back_at ? null : [h("button", { type: "button", class: "btn sm", onclick: () => downloadPaymentFile(file).catch(fail) }, icon("download"), tr("Download")),
    h("button", { type: "button", class: "btn sm", onclick: back }, tr("Not uploaded"))]);
}

async function downloadPaymentFile(file) {
  const response = await fetch(instancePath(`/api/payment-files/${file.id}/xml`), { headers: { "X-Org": currentOrg } });
  if (!response.ok) throw new Error(serverText((await response.json()).error) || tr("Could not download the file"));
  const url = URL.createObjectURL(await response.blob());
  h("a", { href: url, download: `sepa-${file.created_on}-${file.id.slice(0, 8)}.xml` }).click();
  setTimeout(() => URL.revokeObjectURL(url), 60_000);
}

function paymentAccountsDialog(data, saved) {
  const rows = h("div", { style: "margin-bottom:10px" });
  const entries = [];
  const add = (account) => {
    const entry = { iban: inp(printIban(account?.iban), { "aria-label": "IBAN", autocomplete: "off" }), holder: inp(account?.holder ?? data.holder, { "aria-label": tr("Account holder"), maxlength: 70 }),
      version: sel(account?.version || PAIN_VERSIONS[0][0], PAIN_VERSIONS, { "aria-label": tr("File version") }) };
    entry.element = h("fieldset", { class: "invoice-detail-row" }, field("IBAN", entry.iban), field(tr("Account holder"), entry.holder),
      field(tr("File version"), entry.version, tr("Choose the older one only if your bank refuses the newer one.")),
      h("button", { type: "button", class: "btn sm", onclick: () => { entry.element.remove(); entries.splice(entries.indexOf(entry), 1); } }, tr("Remove")));
    entries.push(entry);
    rows.append(entry.element);
  };
  data.accounts.forEach(add);
  if (!data.accounts.length) add();
  modal(tr("Accounts that pay"), [rows, h("button", { type: "button", class: "btn sm", onclick: () => add() }, icon("plus"), tr("Add bank account"))], [{ label: tr("Save"), class: "primary", onclick: async () => {
    const accounts = entries.map(({ iban, holder, version }) => ({ iban: plainIban(iban.value), holder: holder.value.trim(), version: version.value }));
    await api("PUT", "/api/payment-files/accounts", { accounts });
    await saved();
  } }]);
}

/** Shows the totals that the PDFs of accepted invoices print, and saves the ones that a person ticks. */
async function fillTotals(saved) {
  const org = currentOrg;
  const list = await api("GET", "/api/documents/missing-totals").catch((error) => { fail(error); });
  if (!list || org !== currentOrg) return;
  const entries = list.rows.map((row) => {
    const name = [row.vendor || tr("Unknown Vendor"), row.number].filter(Boolean).join(" ");
    const entry = { id: row.id, name,
      amount: () => entry.total.value.trim().replace(/^(-?\d+),(\d{1,2})$/, "$1.$2"),
      valid: () => /^-?\d+(\.\d+)?$/.test(entry.amount()) && /^[A-Z]{3}$/.test(entry.currency.value.trim().toUpperCase()) };
    // What a person types is meant to be saved.
    const typed = () => { entry.tick.checked = Boolean(entry.valid()); };
    entry.total = inp(/^\d+(\.\d)?$/.test(row.total || "") ? Number(row.total).toFixed(2) : row.total || "", { "aria-label": tr`Total of ${name}`, inputmode: "decimal", placeholder: "0.00", style: "width:110px", oninput: typed });
    entry.currency = inp(row.currency || "", { "aria-label": tr`Currency of ${name}`, maxlength: 3, placeholder: tr("EUR"), style: "width:64px", oninput: typed });
    entry.tick = h("input", { type: "checkbox", "aria-label": tr`Save the total of ${name}`, checked: Boolean(entry.valid()) });
    const source = row.evidence;
    // Auto Accept of earlier versions saved no number, and the date is the day of the email.
    if (row.printed) {
      entry.number = inp(row.printed.number, { "aria-label": tr`Number of ${name}`, style: "width:140px", oninput: typed });
      entry.date = h("input", { type: "date", value: row.printed.date, "aria-label": tr`Date of ${name}`, oninput: typed });
    }
    entry.element = h("tr", {}, h("td", {}, entry.tick),
      h("td", {}, h("b", {}, row.vendor || tr("Unknown Vendor")), h("div", { class: "small" }, [row.number, fmtDate(row.date), row.type === "refund" ? tr("Credit note") : null].filter(Boolean).join(" · ")),
        row.printed ? h("div", { class: "row" }, entry.number, entry.date) : null),
      h("td", {}, h("div", { class: "row" }, entry.total, entry.currency), row.problem ? h("div", { class: "small" }, serverText(row.problem)) : null),
      h("td", {}, source ? h("div", { class: "muted small payment-quote" }, source.quote.replace(/\s+/g, " ")) : null,
        row.ocr ? h("div", { class: "small" }, tr("Read from a scan")) : null,
        source ? h("button", { type: "button", class: "btn sm", onclick: () => paymentSource({ id: row.id }, source, org, null, tr("Invoice source")) }, tr`Page ${source.page}`)
          : h("a", { class: "btn sm", href: `/api/documents/${encodeURIComponent(row.id)}/pdf`, target: "_blank", rel: "noreferrer" }, tr("Open PDF"))));
    return entry;
  });
  modal(tr("Fill in totals"), [
    h("p", {}, tr("This is what BillCraft read in the PDFs. Compare each total with its line and correct or untick what is wrong. Where the number was missing, BillCraft also shows the number and the date. Only ticked invoices are saved.")),
    list.count > entries.length ? h("p", { class: "muted small" }, tr`The first ${entries.length} of ${list.count} invoices. Open this list again for the rest.`) : null,
    h("div", { class: "payment-table-scroll" }, h("table", { class: "payment-table totals-table" },
      h("thead", {}, h("tr", {}, h("th", {}, tr("Save")), h("th", {}, tr("Invoice")), h("th", {}, tr("Total")), h("th", {}, tr("In the PDF")))),
      h("tbody", {}, entries.map((entry) => entry.element)))),
  ], [{ label: tr("Save ticked totals"), class: "primary", onclick: async () => {
    const ticked = entries.filter((entry) => entry.tick.checked);
    if (!ticked.length) throw new Error(tr("Tick the invoices to save"));
    const wrong = ticked.find((entry) => !entry.valid());
    if (wrong) throw new Error(tr`${wrong.name} needs a total such as 12.50 and a currency such as EUR`);
    const totals = ticked.map((entry) => ({ id: entry.id, total: entry.amount(), currency: entry.currency.value.trim().toUpperCase(),
      ...(entry.number ? { number: entry.number.value.trim(), date: entry.date.value } : {}) }));
    const done = await api("POST", "/api/documents/missing-totals", { totals });
    toast(trn(done.saved, "{0} total saved", "{0} totals saved", done.saved));
    await reload("docs");
    await saved();
  } }], true);
}

/** What a person can say about a payment reminder in the list of open issues. */
function reminderActions(reminder, reload) {
  const answer = (is_reminder, done) => h("button", { class: "btn sm", onclick: () => answerReminder(reminder.id, { is_reminder }, done).then(reload).catch(fail) },
    is_reminder ? tr("It is a payment reminder") : tr("Not a payment reminder"));
  return [reminder.document ? h("a", { class: "btn sm", href: `/api/documents/${encodeURIComponent(reminder.document)}/pdf`, target: "_blank", rel: "noreferrer" }, tr("Open reminder")) : null,
    only("editor", [h("button", { class: "btn sm", onclick: () => chooseReminderInvoices(reminder, reload) }, reminder.invoices.length ? tr("Change invoices…") : tr("Choose invoice…")),
      reminder.certainty === "question" ? answer(true, tr("Saved as a payment reminder")) : null, answer(false, tr("This is no longer listed as a payment reminder"))])];
}

function issueRow(issue, decide, reload) {
  const invoice = issue.document ? [h("b", {}, issue.vendor || tr("Unknown Vendor")), ` ${issue.invoice_number || ""} `, issue.invoice_date ? h("span", { class: "muted" }, fmtDate(issue.invoice_date)) : null] : ["missing_invoice", "payment_reminder"].includes(issue.kind) ? h("b", {}, issue.vendor) : null;
  const last = issue.decisions.at(-1);
  const link = (label, href, allowed = can("admin")) => allowed ? h("a", { class: "btn sm", href }, label) : null;
  const target = () => {
    if (issue.document) return h("button", { class: "btn sm", onclick: () => {
      S.ui.selected = issue.document; S.ui.scope = null;
      goToInvoices({ search: issue.invoice_number, period: "all", vendor: "", integration: "", tagFilter: [], tagMode: "all", missing: "" });
    } }, tr("Open invoice"));
    if (issue.kind === "monthly_export") {
      const dest = S.destinations.find((dest) => dest.id === issue.destination);
      return dest && can("editor") ? h("button", { class: "btn sm", onclick: () => bookingDialog(dest, issue.months[0]) }, tr("Open month")) : null;
    }
    if (issue.kind === "missing_invoice") {
      const vendor = S.vendors.find((entry) => entry.id === issue.vendor_id);
      return vendor && can("editor") ? h("button", { class: "btn sm", title: tr("Change how often invoices are expected, or turn the warning off"), onclick: () => vendorForm({ vendor }) }, tr("Edit vendor")) : null;
    }
    if (issue.kind === "plugin_missing") return link(tr("Find plugin"), pluginSearchPath(...issue.plugin));
    if (issue.kind === "erp_key") return link(tr("Open ERP connection"), pluginSetupPath(issue.plugin[1]));
    if (issue.kind === "backup") return link(tr("Open backups"), "#/settings/backup");
    if (issue.kind === "collection") return link(tr("Open integration"), "#/integration/" + issue.integration, may("integrations:read"));
    return issue.kind === "bank_data" ? link(tr("Open bank data"), "#/settings/erp-bank") : null;
  };
  const ignore = () => {
    const reason = inp("", { maxlength: 500, placeholder: tr("For example: paid in cash") });
    modal(tr("Ignore this issue"), [h("p", {}, tr("It stays ignored until something about it changes.")), field(tr("Reason"), reason)],
      [{ label: tr("Ignore"), class: "primary", onclick: async () => { if (!reason.value.trim()) throw new Error(tr("Say why this can be ignored")); await decide(issue, "ignored", reason.value.trim()); } }]);
  };
  return h("div", { class: "rowi", "data-entry": issue.id }, h("div", { class: "t" },
    invoice ? h("div", {}, invoice) : null,
    h("div", { class: invoice ? "small" : "" }, issue.doubt ? ERP_PAYMENT_DOUBT[issue.doubt] || serverText(issue.detail) : serverText(issue.detail)),
    issue.payment ? h("div", { class: "small" }, h("b", {}, serverText(issue.payment))) : null,
    issue.reminder?.subject ? h("div", { class: "d" }, tr`Email: ${issue.reminder.subject}`) : null,
    issue.amount || issue.due ? h("div", { class: "small" }, [issue.amount ? issue.kind === "overpaid" ? tr`${exactMoney(issue.amount)} difference` : tr`${exactMoney(issue.amount)} open` : null, issue.due ? issue.reminder ? tr`pay by ${fmtDate(issue.due)}` : tr`due ${fmtDate(issue.due)}` : null].filter(Boolean).join(" · ")) : null,
    issue.tags.length ? h("div", { class: "chips" }, issue.tags.map((tag) => h("span", { class: "pill" }, tag.name))) : null,
    last?.applies && issue.state !== "open" ? h("div", { class: "d" }, `${issue.state === "ignored" ? tr("Ignored") : tr("Acknowledged")} ${fmtTime(last.at)}${last.reason ? `: ${last.reason}` : ""}`) : null,
    last && !last.applies ? h("div", { class: "d" }, tr`Open again, because something changed since ${fmtTime(last.at)}.`) : null,
    issue.reminder ? h("div", { class: "row", style: "margin-top:8px;flex-wrap:wrap" }, reminderActions(issue.reminder, reload)) : null),
  issue.url ? h("a", { href: issue.url, target: "_blank", rel: "noreferrer" }, tr("Open in ERP")) : null,
  issue.kind === "erp_sync" ? link(tr("Open ERP Sync"), // The invoice itself may be gone.
    `#/open/${encodeURIComponent(currentOrg)}/erp_records/${encodeURIComponent(issue.document || issue.id.slice(issue.kind.length + 1))}`, opens("erp-sync")) : null,
  issue.kind === "vendor_sync" ? link(tr("Open vendors"), "#/settings/erp-vendors", opens("erp-vendors")) : null,
  target(),
  !can("editor") ? null : issue.state === "open" ? [h("button", { class: "btn sm", onclick: () => decide(issue, "acknowledged") }, tr("Acknowledge")), h("button", { class: "btn sm", onclick: ignore }, tr("Ignore…"))]
    : h("button", { class: "btn sm", onclick: () => decide(issue, "open") }, tr("Reopen")));
}

/** The part of a run that belongs to the selected organization. An automatic run covers all of them. */
function runOfOrg(run) {
  if (!run || run.org_id === currentOrg) return run;
  const items = (run.items || []).filter((it) => S.integrations.some((i) => i.id === it.integration_id));
  return run.org_id || !items.length ? null : { ...run, items, new_documents: items.reduce((sum, it) => sum + it.new, 0) };
}

// The earlier runs. They only change when a run ends, so drawing the page again does not load them again.
let earlierRuns = { key: "", org: "", list: null };
function loadEarlierRuns() {
  const key = JSON.stringify([currentOrg, S.run?.run?.id, !!S.run?.running]);
  if (earlierRuns.key === key) return;
  const request = { key, org: currentOrg, list: earlierRuns.org === currentOrg ? earlierRuns.list : null };
  earlierRuns = request;
  const show = () => { if (earlierRuns === request && parts()[0] === "collect" && !collectBusy()) renderInPlace(); };
  api("GET", "/api/runs").then((list) => { request.list = list; show(); }, () => { request.failed = true; show(); });
}
// What the Collect page showed last. While that stays the same, the page stays as it is.
let collectShown = "";
const collectFacts = () => JSON.stringify([currentOrg, S.run, S.state, S.orgs, !!earlierRuns.list, earlierRuns.list?.[0]?.id]);
/** Drawing the page again would take away what the person is using. */
const collectBusy = () => !!$(".modal-back") || !!$(".menu") || !!$(".vnc-frame") || ["INPUT", "TEXTAREA", "SELECT", "IFRAME"].includes(document.activeElement?.tagName);

/** Starts a run for an integration of any organization, which then becomes the selected one. */
async function startRunIn(org, id) {
  try {
    if (org !== currentOrg) {
      await switchOrg(org, false);
      render();
      toast(tr`Switched to ${S.state.organization}`);
    }
    await startRun("force", [id]);
  } catch (e) { fail(e); }
}
const waitsForSignIn = (it) => it.status === "sign_in" || it.reason === "Needs sign-in";
/** Sign-ins that other organizations wait for, except those that the page lists anyway. Only administrators can sign in. */
function otherSignIns(listed) {
  if (!can("admin")) return null;
  const active = S.run?.running ? S.run.run?.items || [] : [];
  const rows = S.orgs.filter((org) => org.id !== currentOrg).flatMap((org) => (org.collectors || []).flatMap((entry) => {
    // The organizations only know how the run before this one ended.
    const now = active.find((it) => it.integration_id === entry.id && it.status !== "queued");
    if (!(now ? waitsForSignIn(now) : entry.needs_sign_in) || listed.some((it) => it.integration_id === entry.id && waitsForSignIn(it))) return [];
    return [h("div", { class: "row" }, h("span", {}, trParts`${h("b", {}, org.name)}: ${entry.name} needs you to sign in.`), h("span", { class: "spacer" }),
      now?.status === "sign_in" ? h("button", { class: "btn sm", onclick: () => { S.ui.collectAll = true; S.ui.liveFor = entry.id; render(); } }, tr("Sign in"))
        : S.run?.running ? null : h("button", { class: "btn sm", title: tr`Switches to ${org.name}`, onclick: () => startRunIn(org.id, entry.id) }, tr("Sign in")))];
  }));
  return rows.length ? h("div", { class: "notice", role: "group", "aria-label": tr("Sign-ins for other organizations"), style: "display:grid;gap:8px" }, rows) : null;
}

const isFinished = (it) => !["queued", "checking", "sign_in", "options", "choosing", "collecting"].includes(it.status);
function collectPage() {
  loadEarlierRuns();
  collectShown = collectFacts();
  const data = S.run || {};
  const choice = can("admin") && S.orgs.length > 1;
  const all = choice && S.ui.collectAll;
  const part = all ? (run) => run : runOfOrg;
  const own = part(data.run);
  // An automatic run can go on for other organizations when this one is done.
  const current = data.running && own && (all || own.org_id || !own.items.every(isFinished)) ? own : null;
  const running = !!current;
  const earlier = earlierRuns.list?.map(part).filter(Boolean);
  const run = own || earlier?.[0];
  const main = h("main", { class: "main" });
  const scope = (value, label) => h("button", { class: all === value ? "on" : "", "aria-pressed": String(all === value), onclick: () => { S.ui.collectAll = value; render(); $(".collect-scope .on")?.focus(); } }, label);
  main.append(pageHead(tr("Collect"), !may("integrations:change") ? tr("Collects new invoices in the background. If an integration needs a sign-in, an administrator has to do it.") : running ? tr("Sign-ins show up here when an integration needs you. You can leave this view, collecting continues.") : tr("Run all checks each integration, asks you to sign in where needed, and collects new invoices in the background."),
    choice ? h("div", { class: "seg collect-scope", role: "group", "aria-label": tr("Organizations") }, scope(false, S.state.organization), scope(true, tr("All organizations"))) : null,
    running && (can("admin") || can("editor") && run.org_id) ? h("button", { class: "btn", onclick: async () => { await api("POST", "/api/run/stop"); toast(tr("Stopping…")); } }, tr("Stop all")) : null));
  const body = h("div", { class: "page-body" });
  main.append(body);
  body.append(...[otherSignIns(all ? run?.items || [] : [])].filter(Boolean));
  if (data.running && !running) {
    const other = S.orgs.find((org) => org.id === data.run?.org_id);
    body.append(h("p", { class: "notice", role: "status" }, tr`BillCraft is collecting for ${other ? other.name : tr("another organization")}.${can("editor") ? tr(" You can start here when it is done.") : ""}`));
  }
  if (!data.running && can("editor")) {
    if (all) body.append(h("p", { class: "muted small" }, tr`These buttons collect for ${S.state.organization} only.`));
    body.append(h("div", { class: "cards", style: "margin-bottom:16px" },
      modeCard(tr("Run all"), tr("Skips integrations that already collected today."), "smart", true),
      may("integrations:change") ? modeCard(tr("Only ready ones"), tr("You won’t be asked to sign in, handy when you are short on time."), "ready") : null,
      modeCard(tr("Run every integration"), tr("Runs every integration, even ones that are up to date."), "force")));
  }
  if (!run && !earlier && !earlierRuns.failed) { body.append(h("div", { class: "muted", role: "status" }, tr("Loading…"))); return main; }
  if (!S.integrations.length && !run) {
    body.append(h("div", { class: "card empty" }, h("h3", {}, may("integrations:change") ? tr("Add your first integration") : tr("No integrations yet")), h("div", {}, may("integrations:change") ? tr("Start syncing your email account, or add a web portal.") : tr("An administrator can add them."))));
    return main;
  }
  if (!run) { body.append(h("div", { class: "muted" }, earlierRuns.failed ? tr("The earlier runs could not be loaded") : tr("Never run"))); return main; }
  const items = run.items || [];
  const finished = items.filter(isFinished).length;
  const newCount = items.reduce((a, i) => a + i.new, 0);
  const headline = run.mode === "options" ? (running ? tr("Loading choices") : items[0]?.status === "done" ? serverText(items[0].reason) || tr("Choices loaded") : tr`Loading choices: ${serverText(items[0]?.reason) || STATES[items[0]?.status] || tr("not finished")}`) : run.mode === "sign-in" ? (running ? tr("Testing the sign-in") : items.every((i) => i.status === "done") ? tr("Sign-in works") : tr`Sign-in test: ${serverText(items[0]?.reason) || tr("not finished")}`) : running ? tr`Collecting from ${items.filter((i) => i.status !== "skipped").length} integrations` : newCount ? trn(newCount, "{0} new invoice collected", "{0} new invoices collected", newCount) : items.some((i) => i.status === "failed" || i.reason === "Needs sign-in") ? tr("Needs your attention") : tr("You are up to date");
  body.append(h("div", { class: "card" },
    h("div", { class: "row" }, h("b", {}, headline), h("span", { class: "spacer" }), h("span", { class: "muted small" }, `${running ? tr("Started") : tr("Last run")} ${fmtTime(run.started_at)}${run.trigger ? ` · ${run.trigger === "schedule" ? tr("automatic") : tr("started by hand")}` : ""}`)),
    h("div", { class: "progress" }, h("div", { style: `width:${items.length ? (finished / items.length) * 100 : 0}%` })),
    h("div", { class: "muted small" }, tr`${finished} of ${items.length} done`)));
  if (!all && !data.running && items.length && items.every((i) => i.status === "skipped" && i.reason === "Up to date")) {
    body.append(h("div", { class: "card" }, h("h2", {}, tr("Everything is up to date")), h("div", { class: "desc" }, tr("Every integration collected invoices within the last day. Run them anyway to check for new ones.")), only("editor", h("button", { class: "btn primary", onclick: () => startRun("force") }, tr("Run anyway")))));
  }
  const live = (data.live || []).filter((id) => items.some((i) => i.integration_id === id));
  const signIn = items.find((i) => i.status === "sign_in");
  const watch = S.ui.liveFor && live.includes(S.ui.liveFor) ? S.ui.liveFor : signIn && live.includes(signIn.integration_id) ? signIn.integration_id : null;
  if (watch) body.append(liveView(watch, items.find((i) => i.integration_id === watch)));
  else if (S.state.vnc && running && live.length && !S.ui.vncHidden) body.append(vncView(live[0], items.find((i) => i.integration_id === live[0])));
  for (const [title, sts] of [[tr("Needs you"), ["sign_in", "choosing"]], [tr("In progress"), ["checking", "options", "collecting"]], [tr("Up next"), ["queued"]], [tr("Done"), ["done", "failed", "stopped"]], [tr("Skipped"), ["skipped"]]]) {
    const g = items.filter((i) => sts.includes(i.status));
    if (!g.length) continue;
    body.append(h("div", { class: "group-title" }, title));
    for (const it of g) body.append(runItem(it, live.includes(it.integration_id), !!data.running, all));
  }
  body.append(runHistory(earlier));
  return main;
}
function modeCard(title, text, mode, primary) { return h("div", { class: "card" }, h("h2", {}, title), h("div", { class: "desc" }, text), h("button", { class: "btn " + (primary ? "primary" : ""), onclick: () => startRun(mode) }, title)); }

const openLogs = new Set();
function runItem(it, hasLive, running, all) {
  const [dot] = STATUS_TEXT[it.status] || [""];
  const shown = openLogs.has(it.integration_id);
  const logBox = h("div", { class: "log mono", "data-log": it.integration_id, style: (shown ? "" : "display:none;") + "margin-top:-4px;margin-bottom:8px" }, (it.log || []).map(serverText).join("\n") || tr("Nothing yet"));
  // An integration that was deleted since then has no organization, and nothing to start.
  const org = S.integrations.some((i) => i.id === it.integration_id) ? currentOrg : S.orgs.find((o) => o.collectors?.some((i) => i.id === it.integration_id))?.id;
  return h("div", {},
    h("div", { class: "run-item" }, h("span", { class: "dot " + dot }), h("div", { style: "flex:1" }, h("b", {}, it.name), all && it.org_name ? h("span", { class: "pill", style: "margin-left:8px" }, it.org_name) : null, h("div", { class: "small muted" }, itemText(it))),
      hasLive ? h("button", { class: "btn sm" + (it.status === "sign_in" ? " primary" : ""), onclick: () => { S.ui.liveFor = it.integration_id; render(); } }, it.status === "sign_in" ? tr("Sign in") : tr("Watch")) : null,
      it.status === "choosing" && it.prompt && may("integrations:change") ? h("button", { class: "btn sm primary", onclick: () => choiceDialog(it, true) }, tr("Choose")) : null,
      it.reason === "Needs sign-in" && org && !running && may("integrations:change") ? h("button", { class: "btn sm primary", onclick: () => startRunIn(org, it.integration_id) }, tr("Sign in")) : null,
      it.status === "failed" && org && !running && can("editor") ? h("button", { class: "btn sm", onclick: () => startRunIn(org, it.integration_id) }, tr("Try again")) : null,
      it.log && h("button", { class: "btn sm ghost", onclick: () => { if (openLogs.has(it.integration_id)) openLogs.delete(it.integration_id); else openLogs.add(it.integration_id); logBox.style.display = openLogs.has(it.integration_id) ? "block" : "none"; } }, tr("Details"))),
    logBox);
}

function liveView(id, item) {
  if (S.state?.vnc) return vncView(id, item);
  const img = h("img", { alt: tr("Browser"), title: tr("Click to click in the page") });
  const refresh = () => { img.src = instancePath(`/api/live/${id}/screen?t=${Date.now()}`); };
  const again = (ms) => { clearTimeout(window.__lv); window.__lv = setTimeout(() => { if (document.body.contains(img)) refresh(); }, ms); };
  img.onload = () => again(900);
  img.onerror = () => again(2000);
  const pos = (e) => { const r = img.getBoundingClientRect(); return { x: (e.clientX - r.left) * (1280 / r.width), y: (e.clientY - r.top) * (900 / r.height) }; };
  img.addEventListener("click", async (e) => { try { await api("POST", `/api/live/${id}/input`, { kind: "click", ...pos(e) }); again(300); } catch (er) { fail(er); } });
  img.addEventListener("wheel", (e) => { e.preventDefault(); api("POST", `/api/live/${id}/input`, { kind: "scroll", ...pos(e), text: String(e.deltaY * 2) }).catch(() => {}); }, { passive: false });
  const text = inp("", { placeholder: tr("Type here, then Send (goes into the field you clicked)"), style: "flex:1;min-width:200px" });
  const send = async (kind, t) => { try { await api("POST", `/api/live/${id}/input`, { kind, text: t }); again(300); } catch (e) { fail(e); } };
  text.addEventListener("keydown", (e) => { if (e.key === "Enter") { e.preventDefault(); if (text.value) { send("text", text.value); text.value = ""; } else send("key", "Enter"); } });
  refresh();
  return h("div", { class: "live" },
    h("div", { class: "bar" }, h("b", {}, item ? item.name : tr("Browser")), h("span", { class: "muted small" }, item?.status === "sign_in" ? tr("Sign in below. Saved passwords and one-time codes are filled in automatically.") : tr("Live view of the browser")), h("span", { class: "spacer" }),
      ...pageButtons(id),
      h("button", { class: "btn sm primary", onclick: async () => { await api("POST", `/api/live/${id}/signed-in`); toast(tr("Checking sign-in…")); } }, tr("I'm signed in")),
      h("button", { class: "btn sm ghost", onclick: () => { S.ui.liveFor = null; render(); } }, tr("Hide"))),
    img,
    h("div", { class: "bar" }, text, h("button", { class: "btn sm", onclick: () => { if (text.value) { send("text", text.value); text.value = ""; } } }, tr("Send")),
      ...["Enter", "Tab", "Backspace"].map((k) => h("button", { class: "btn sm", onclick: () => send("key", k) }, k))));
}

// The real browser window on the server's screen, through noVNC: click, type, scroll and paste as
// on your own computer (pop-ups, captchas and two-factor prompts included).
function vncView(id, item) {
  const src = "/vnc/vnc_lite.html?scale=true&path=" + encodeURIComponent(instancePath("/vnc/ws").slice(1));
  return h("div", { class: "live" },
    h("div", { class: "bar" }, h("b", {}, item ? item.name : tr("Browser")),
      h("span", { class: "muted small" }, item?.status === "sign_in" ? tr("Sign in in the browser below. Saved passwords and one-time codes are filled in automatically.") : tr("The browser on the server, live")),
      h("span", { class: "spacer" }),
      h("a", { class: "btn sm", href: src, target: "_blank" }, tr("Open in new tab")),
      ...(id ? pageButtons(id) : []),
      id ? h("button", { class: "btn sm primary", onclick: async () => { await api("POST", `/api/live/${id}/signed-in`); toast(tr("Checking sign-in…")); } }, tr("I'm signed in")) : null,
      h("button", { class: "btn sm ghost", onclick: () => { S.ui.liveFor = null; S.ui.vncHidden = true; render(); } }, tr("Hide"))),
    h("iframe", { class: "vnc-frame", src, title: tr("Live browser"), allow: "clipboard-read; clipboard-write" }));
}

// Buttons for the live browser: load the page again, or forget this site's cookies and sign-in.
function pageButtons(id) {
  const act = async (kind, msg) => { try { await api("POST", `/api/live/${id}/input`, { kind }); toast(msg); } catch (e) { fail(e); } };
  return [
    h("button", { class: "btn sm", title: tr("Load the page again"), onclick: () => act("reload", tr("Page refreshed")) }, tr("↻ Refresh page")),
    h("button", { class: "btn sm", title: tr("Forget this browser's cookies and the site's stored data, then reload"), onclick: () => confirmBox(tr("Clear cookies"), tr("Sign this browser out by forgetting its cookies and the site's stored data? The page loads again afterwards."), tr("Clear cookies"), () => act("clear-cookies", tr("Cookies cleared"))) }, tr("Clear cookies")),
  ];
}

async function testSignIn(id) {
  try {
    S.ui.vncHidden = false;
    await api("POST", `/api/integrations/${id}/test-sign-in`);
    toast(tr("Testing the sign-in…"));
    await reload("state", "run");
    render();
  } catch (e) { fail(e); }
}

function runHistory(runs) {
  const wrap = h("div", { style: "margin-top:24px" }, h("div", { class: "group-title" }, tr("Earlier runs")));
  if (!runs) wrap.append(h("div", { class: "muted", role: "status" }, earlierRuns.failed ? tr("The earlier runs could not be loaded") : tr("Loading…")));
  else if (!runs.length) wrap.append(h("div", { class: "muted" }, tr("Never run")));
  else {
    const tbl = h("table", {}, h("thead", {}, h("tr", {}, h("th", {}, tr("Started")), h("th", {}, tr("How")), h("th", {}, tr("Integrations")), h("th", { style: "text-align:right" }, tr("New invoices")))));
    const tb = h("tbody");
    for (const r of runs.slice(0, 15)) tb.append(h("tr", {}, h("td", { style: "white-space:nowrap" }, fmtTime(r.started_at)), h("td", { class: "muted" }, r.trigger ? [r.trigger === "schedule" ? tr("Automatic") : tr("By hand"), " · "] : null, { smart: tr("Run all"), ready: tr("Only ready"), force: tr("Every integration") }[r.mode] || r.mode),
      h("td", { class: "small" }, r.items.map((i) => `${i.name}: ${i.status === "done" ? tr`${i.new} new` : serverText(i.reason) || STATES[i.status] || i.status}`).join(" · ") || tr("Nothing to run")), h("td", { class: "num" }, r.new_documents)));
    tbl.append(tb);
    wrap.append(h("div", { class: "card", style: "padding:0" }, tbl));
  }
  return wrap;
}

// ---------- recently deleted ----------
function deletedPage() {
  const del = S.docs.filter((d) => d.deleted_at).sort((a, b) => b.deleted_at.localeCompare(a.deleted_at));
  const main = h("main", { class: "main" });
  main.append(pageHead(tr("Recently Deleted"), tr("Documents you delete will appear here"),
    del.length && can("editor") ? h("button", { class: "btn danger", onclick: () => confirmBox(tr("Permanently Delete Documents"), tr`Delete ${del.length} documents for good?`, tr("Delete Permanently"), async () => { await api("POST", "/api/documents/purge", { ids: del.map((d) => d.id) }); await reload("docs", "state"); render(); }) }, tr("Delete all")) : null));
  const body = h("div", { class: "page-body" });
  main.append(body);
  if (!del.length) { body.append(h("div", { class: "card empty" }, h("h3", {}, tr("No deleted documents")), h("div", {}, tr("Documents you delete will appear here")))); return main; }
  const tbl = h("table", {}, h("thead", {}, h("tr", {}, h("th", {}, tr("Date")), h("th", {}, tr("Vendor")), h("th", {}, tr("Invoice ID")), h("th", { style: "text-align:right" }, tr("Amount")), h("th", {}, tr("Deleted")), h("th", {}, ""))));
  const tb = h("tbody");
  for (const d of del) tb.append(h("tr", {}, h("td", {}, fmtDate(d.date)), h("td", {}, d.vendor), h("td", { class: "mono" }, d.invoice_id || d.metadata?.file_name || ""), h("td", { class: "num" }, money(d)), h("td", { class: "muted" }, ago(d.deleted_at)),
    h("td", {}, only("editor", h("div", { class: "row", style: "justify-content:flex-end" },
      h("button", { class: "btn sm", onclick: async () => { await api("POST", "/api/documents/restore", { ids: [d.id] }); toast(tr("Restored")); await reload("docs", "state"); render(); } }, tr("Restore")),
      h("button", { class: "btn sm ghost danger", onclick: async () => {
        try {
          await api("POST", "/api/documents/purge", { ids: [d.id] });
          await reload("docs", "state"); render();
        } catch (error) { fail(error); }
      } }, tr("Delete Permanently")))), S.state?.erpConnection && can("editor") ? erpLines(d.id) : null)));
  tbl.append(tb);
  body.append(h("div", { class: "card", style: "padding:0" }, tbl));
  return main;
}

// ---------- organizations ----------
function orgsPage() {
  const grid = h("div", { class: "cards", style: "grid-template-columns:repeat(auto-fill,minmax(360px,1fr))" }, S.orgs.map((o) => h("div", { class: "org-card" },
    h("h3", {}, o.name), h("div", { class: "muted" }, `${invoicesText(o.invoices)} · ${trn(o.integrations, "{0} integration", "{0} integrations", o.integrations)}`),
    h("div", { class: "row", style: "margin-top:16px" },
      h("button", { class: "btn " + (o.id === currentOrg ? "primary" : ""), onclick: () => switchOrg(o.id) }, o.id === currentOrg ? tr("Selected") : tr("Select Organization")),
      h("button", { class: "btn", onclick: async () => { if (o.id !== currentOrg) { currentOrg = o.id; localStorage.setItem("billcraft-org", o.id); await reload(); } location.hash = "#/settings/general"; } }, tr("Settings"))))));
  return h("div", { class: "page", style: "height:100vh" },
    h("div", { class: "page-head" }, h("div", { class: "row" }, h("a", { class: "icon-btn", href: "#/invoices", title: tr("Back") }, icon("back", "ico")), h("h1", {}, tr("Overview")))),
    h("div", { class: "page-body", style: "padding-bottom:90px" }, grid),
    may("organizations:change") && h("div", { class: "bottom-bar" }, h("button", { class: "btn primary", onclick: newOrgDialog }, icon("plus"), tr("Create New Organization"))));
}
function newOrgDialog() {
  document.querySelectorAll(".menu").forEach((m) => m.remove());
  const name = inp("", { placeholder: tr("My Company") }), vat = inp("", { placeholder: tr("optional") }), start = h("input", { type: "date" });
  modal(tr("New Organization"), [field(tr("Company Name"), name), field(tr("VAT Number (optional)"), vat, tr("It is used to detect if an invoice includes your VAT number.")), field(tr("Start Date"), start, tr("Only invoices from this date and newer will be downloaded."))],
    [{ label: tr("Create Organization"), class: "primary", onclick: async () => {
      const o = await api("POST", "/api/orgs", { name: name.value, vat_number: vat.value, skip_before: start.value });
      toast(tr("Organization created")); await switchOrg(o.id);
    } }]);
}

// ---------- settings area ----------
// Links to the former plugin pages keep working.
function settingsRoute(page = "general", arg, extra) {
  if (page === "provider-plugins") return ["plugins", "provider"];
  if (page === "exporter-plugins") return ["plugins", "exporter", arg];
  return [page, arg, extra];
}
const SETTINGS_TITLES = { people: tr("People"), notifications: tr("Notifications"), plugins: tr("Plugins"), erp: "ERP", "erp-mappings": tr("ERP Mappings"), "erp-sync": tr("ERP Sync"), "erp-vendors": tr("ERP Vendors"), "erp-bank": tr("ERP Bank Data") };

function settingsShell(page, arg, extra) {
  const link = (p, ic, label) => opens(p) && sideNavLink("#/settings/" + p, icon(ic), label, page === p);
  const side = h("aside", { class: "side" },
    h("div", { class: "side-top" }, h("span", { class: "grow muted small", style: "padding-left:8px" }, S.state?.organization), h("a", { class: "icon-btn", href: "#/invoices", title: tr("Back") }, icon("back", "ico"))),
    h("nav", { class: "side-nav" },
      ["general", "tags", "plugins"].some(opens) && h("div", { class: "side-head" }, tr("General")),
      link("general", "sliders", tr("Settings")), opens("plugins") && sideNavLink("#/settings/plugins", icon("box"), tr("Plugins"), ["plugins", "plugin", "erp"].includes(page), pluginBadge()), link("tags", "tag", tr("Tags")), link("export", "upload", tr("Export")), link("notifications", "alert", tr("Notifications")), link("people", "users", tr("People")), link("server", "server", tr("Server")), link("backup", "download", tr("Backup & Restore")),
      may("mappings:read") && h("div", { class: "side-head" }, tr("ERP")),
      link("erp-mappings", "tag", tr("Mappings")), link("erp-sync", "upload", tr("Sync")), link("erp-vendors", "users", tr("Vendors")), link("erp-bank", "building", tr("Bank Data")),
      may("integrations:read") && [h("div", { class: "side-head" }, h("span", {}, tr`Your Integrations (${S.integrations.length})`), may("integrations:change") && h("button", { class: "icon-btn", style: "width:24px;height:24px", title: tr("Add Integration"), onclick: (e) => addIntegrationMenu(e.currentTarget) }, icon("plus"))),
      S.integrations.map((i) => h("a", { href: "#/integration/" + i.id, class: page === "integration" && arg === i.id ? "active" : "" }, integrationAvatar(i), h("span", { class: "label" }, i.name), integrationDot(i))),
      can("admin") && destinationNav()]),
    h("div", { class: "side-foot" }, h("img", { src: iconUrl(), alt: "" }), h("div", { style: "flex:1" }, h("b", {}, "BillCraft"), h("div", { class: "muted small" }, tr`Version ${S.state?.version || ""}`))));
  const pages = { general: generalSettings, plugins: () => pluginsSettings(arg, extra), plugin: () => pluginSetup(decode(arg || "")), tags: tagsSettings, export: exportSettings, notifications: notificationSettings, erp: erpSettings, "erp-mappings": () => erpPage("erp-mappings", erpMappings, decode(arg || "")), "erp-sync": () => erpPage("erp-sync", erpSync, decode(arg || "")), "erp-vendors": erpVendors, "erp-bank": erpBank, people: peopleSettings, server: serverSettings, backup: backupSettings, integration: () => integrationPage(arg) };
  const setupName = page === "plugin" ? installedPlugin(decode(arg || ""))?.name : null;
  const title = page === "plugin" ? h("h1", {}, h("a", { class: "crumb", href: "#/settings/plugins" }, tr("Plugins")), " / ", setupName || tr("Not installed"))
    : h("h1", {}, SETTINGS_TITLES[page] || tr("Settings"));
  const content = (pages[page] || generalSettings)();
  return h("div", { class: "shell" }, side, h("main", { class: "page" }, h("div", { class: "page-head" }, title, page === "plugins" ? pluginActions() : content.headActions), content));
}

const ERP_OPERATIONS = {
  capabilities: tr("List supported operations"), health: tr("Check the connection"), upsert_invoice: tr("Create and update drafts"),
  upsert_credit_note: tr("Create and update draft credit notes"),
  upsert_divided_invoice: tr("Create and update drafts that are divided among several tags"),
  lookup_invoice_write: tr("Confirm sent drafts"), attach_original: tr("Upload original PDFs"), find_invoices: tr("Find duplicates"),
  read_invoice: tr("Read invoice status"), search_records: tr("Search vendors, tag targets and bank accounts"), resolve_vendor: tr("Check vendor mappings"),
  resolve_tags: tr("Check tag mappings"), booked_transactions: tr("Read booked transactions"), confirmed_allocations: tr("Read confirmed payments"),
  coverage: tr("Report bank data coverage"), read_changes: tr("Wait for changes and requests"), read_upload: tr("Fetch a PDF uploaded in the ERP"),
  answer_requests: tr("Report the results of requests"), send_overview: tr("Send the open work, if you turn it on"),
  read_vendors: tr("Read linked vendors, if you turn on their sync"), list_vendors: tr("List vendors without a link"), update_vendor: tr("Change linked vendors, but not their bank details"),
  list_companies: tr("List the companies that the account can use, when you ask for them"),
};
const ERP_STATUS = {
  approval_required: tr("The plugin changed. Review its requests and approve them again. Until then, BillCraft does not use the connection."),
};
const ERP_OUTCOMES = {
  connected: tr("Connected."),
  not_verified: tr("The adapter answered without contacting the ERP, so the address and credential are not verified."),
  credential_rejected: tr("The ERP rejected the credential."),
  company_refused: tr("The credential works, but its account cannot use this company."),
  not_allowed: tr("The ERP refused the request. Either the account cannot use this company, or it lacks a right."),
  unreachable: tr("Could not connect to the ERP. Check the address, the network and the certificate. The certificate must come from a public certificate authority."),
  timed_out: tr("The ERP did not answer in time."),
  rate_limited: tr("The ERP is limiting requests. Try again later."),
  erp_error: tr("The ERP was reached but reported an error. Check its logs."),
  endpoint_missing: tr("The ERP does not have the requested endpoint. Check that the BillCraft module is installed there."),
  unexpected_response: tr("The address gave an unexpected response. Check that it leads directly to the ERP."),
  adapter_error: tr("The adapter could not complete the request. Check for an adapter update."),
};
const ERP_HEALTH = { ready: tr("Ready"), degraded: tr("Working with problems"), unavailable: tr("Unavailable") };

// What the known ERP plugins expect as the company.
const ERP_COMPANY_HINTS = {
  "odoo-community": tr("Odoo expects the number of the company, not its name."),
  erpnext: tr("ERPNext expects the exact name of the company, not its abbreviation."),
};

// BillCraft warns this long before a key expires, like the open issues.
const ERP_KEY_WARNING = 21 * 86400000;
function erpKeyDate(expires, keyLabel) {
  if (!expires) return null;
  const left = new Date(expires) - Date.now();
  return h("p", { class: left <= ERP_KEY_WARNING ? "notice" : "small muted" }, left <= 0
    ? tr`The ${keyLabel} expired on ${fmtDate(expires)}. Create a new one in the ERP and save it here.`
    : tr`The ${keyLabel} expires on ${fmtDate(expires)}.${left <= ERP_KEY_WARNING ? tr(" Create a new one in the ERP and save it here before then.") : ""}`);
}

// The result says when the key expires, unless the page does already.
function erpTestResult(saved, packageId, company, keyLabel) {
  // Older versions stored every 403 as a rejected credential.
  const test = saved.outcome === "credential_rejected" && saved.http_status === 403 ? { ...saved, outcome: "not_allowed" } : saved;
  const wrongCompany = company?.trim() && ["company_refused", "not_allowed"].includes(test.outcome)
    ? tr` You entered “${company.trim()}”. ${ERP_COMPANY_HINTS[packageId] ?? tr("Check how the ERP identifies the company.")}` : null;
  const supported = Object.keys(ERP_OPERATIONS).filter((id) => id !== "capabilities" && test.operations?.includes(id));
  const missing = Object.keys(ERP_OPERATIONS).filter((id) => id !== "capabilities" && !test.operations?.includes(id));
  const list = (ids) => ids.map((id) => ERP_OPERATIONS[id]).join(", ") || tr("None");
  // A working credential says nothing about the state of the ERP behind it.
  const troubled = !!test.health && test.health.state !== "ready";
  return [
    h("p", { class: test.outcome === "connected" && !troubled ? null : "notice small" },
      test.outcome === "connected" && troubled ? tr("The credential works, but the ERP reports a problem.") : ERP_OUTCOMES[test.outcome], test.http_status ? tr` (HTTP ${test.http_status})` : null, wrongCompany),
    h("p", { class: "small muted" }, tr`Last tested ${fmtTime(test.tested_at)}`),
    test.health ? h("p", {}, tr`Health: ${ERP_HEALTH[test.health.state]} · ${test.health.provider_version}`)
      : test.operations && !test.operations.includes("health") ? h("p", {}, tr("Health: not supported by this adapter")) : null,
    keyLabel ? erpKeyDate(test.health?.credential_expires_at, keyLabel) : null,
    test.operations ? h("details", {}, h("summary", {}, tr("Supported features")), h("p", {}, h("b", {}, tr("Supported: ")), list(supported)), h("p", {}, h("b", {}, tr("Not supported: ")), list(missing))) : null,
  ];
}

// Whether the live connection works, as one phrase, and whether it needs attention.
function erpLiveState({ status, heard_at }) {
  const heard = tr`Last change or request: ${heard_at ? fmtTime(heard_at * 1000) : tr("none yet")}`;
  const failure = status?.outcome && ERP_OUTCOMES[status.outcome] + (status.http_status ? ` (HTTP ${status.http_status})` : "");
  const [text, trouble] = {
    connected: () => [tr("Connected.")],
    connecting: () => [tr("Connecting…")],
    module_outdated: () => [tr("The BillCraft module in the ERP does not support the live connection yet. Update it there. Scheduled reads continue."), true],
    occupied: () => [tr("Another BillCraft already uses the live connection for this company. This one connects when the other one stops. Scheduled reads continue."), true],
    interrupted: () => [tr`Interrupted. ${failure || tr("BillCraft could not save what the ERP sent.")} BillCraft tries again by itself, and scheduled reads continue.`, true],
  }[status?.condition ?? "connecting"]();
  return [h("p", { class: trouble ? "notice" : null }, text), h("p", { class: "small muted" }, heard)];
}

// Whether people in the ERP see what is open here, and the address for the links there.
function erpOverviewSetting(overview, save, typed) {
  const suggested = () => location.origin + instancePath("/").replace(/\/$/, "");
  const toggle = checkbox(tr("Show open work in the ERP"), overview.enabled,
    tr("The BillCraft page in the ERP then lists invoices waiting for review, ERP records that need a decision, and open issues. Everybody who can read this company's vendor bills there sees vendors, numbers, dates and amounts. Bank details and error messages stay here."), true);
  toggle.input.onchange = (event) => save(!overview.enabled, overview.enabled ? overview.address : overview.address ?? suggested(),
    overview.enabled ? tr("BillCraft tells the ERP to remove the open work") : tr("BillCraft sends the open work to the ERP"))(event);
  const address = overview.enabled ? inp(typed ?? overview.address ?? "", { type: "url", placeholder: suggested(), "aria-label": tr("Address for links") }) : null;
  let sent;
  if (address) address.onchange = (event) => { sent = address.value; return save(true, address.value.trim(), address.value.trim() ? tr("The links use this address") : tr("The entries have no links"))(event); };
  const typedNow = () => address && address.value !== sent && address.value.trim() !== (overview.address ?? "") ? address.value : undefined;
  // A redrawn page keeps what somebody typed, but then the browser reports no change.
  if (address) {
    address.onblur = (event) => { if (typedNow() !== undefined) address.onchange(event); };
    address.onkeydown = (event) => { if (event.key === "Enter") address.blur(); };
  }
  const state = h("div", {});
  const follow = ({ enabled, delivery } = {}) => {
    const failure = delivery?.outcome && ERP_OUTCOMES[delivery.outcome] + (delivery.http_status ? ` (HTTP ${delivery.http_status})` : "");
    state.replaceChildren(...[!enabled ? delivery?.condition === "failed" && overview.address !== null && h("p", { class: "notice" }, tr`BillCraft could not tell the ERP yet that this is off, so it may still show earlier entries. ${failure} BillCraft tries again by itself.`) : {
      sent: () => h("p", { class: "small muted" }, tr`Last sent: ${fmtTime(delivery.at * 1000)}`),
      module_outdated: () => h("p", { class: "notice" }, tr("The BillCraft module in the ERP has no page for the open work yet. Update it there.")),
      failed: () => h("p", { class: "notice" }, tr`The open work could not be sent. ${failure} BillCraft tries again by itself.`),
    }[delivery?.condition]?.()].filter(Boolean));
  };
  follow(overview);
  return Object.assign(h("div", {}, toggle,
    address ? field(tr("Address for links"), address, tr`Where people open BillCraft in their browser. Leave it empty to show the entries without links.${typedNow() !== undefined ? tr(" This address is not saved yet. Select it and press Enter to save it.") : ""}`) : null, state), { follow, typed: typedNow });
}

// Opens the setup page of the organization's ERP plugin, or the ERP plugins if none is connected.
function erpSettings() {
  const org = currentOrg;
  const wrap = h("div", { class: "content" }, h("p", { class: "muted" }, tr("Loading…")));
  api("GET", "/api/erp-connection").then(({ connection: current, parked }) => {
    if (org !== currentOrg || !wrap.isConnected) return;
    const connection = current ?? parked[0];
    location.replace(connection ? pluginSetupPath(connection.package) : "#/settings/plugins/erp");
  }, (error) => wrap.replaceChildren(h("p", { class: "notice" }, error.message)));
  return wrap;
}

// An organization has a main ERP. Another one can get copies of its invoices.
const erpCopies = () => S.state?.erpCopies ?? [];
// The address for one of the ERPs that get copies, or for the main ERP without one.
const erpPath = (path, erp) => erp ? `${path}?connection=${encodeURIComponent(erp.id)}` : path;
const erpLabel = (label, erp) => erpCopies().length ? tr`${label} in ${(erp ?? S.state.erp)?.name || tr("the ERP")}` : label;
// What each ERP has of an invoice.
const erpLines = (id) => [null, ...erpCopies()].flatMap((erp) => [erpLinkLine(id, erp), erpTransferLine(id, erp)]);

function erpPicker(erp, pick) {
  const copies = erpCopies();
  if (!copies.length) return null;
  const picker = sel(erp?.id ?? "", [["", S.state.erp?.name || tr("Main ERP")], ...copies.map(({ id, name }) => [id, tr`${name} (copies)`])], { "aria-label": tr("ERP") });
  picker.onchange = () => pick(copies.find(({ id }) => id === picker.value) ?? null);
  return h("div", { class: "row", style: "margin-bottom:12px" }, h("span", { class: "muted small" }, tr("ERP")), picker);
}

// The address of a settings page about one ERP.
const erpHash = (page, erp) => `#/settings/${page}${erp ? `/${encodeURIComponent(erp.id)}` : ""}`;

// A page about the ERP in the address, with a choice if there are several. `next` leads on to the
// following ERP without loading the page again, so an entry that a link asked for is still known.
function erpPage(name, page, id) {
  const holder = h("div");
  const open = (erp) => {
    const order = [null, ...erpCopies()];
    const at = order.findIndex((other) => other?.id === erp?.id) + 1;
    holder.replaceChildren(page(erp, erpPicker(erp, (other) => { location.hash = erpHash(name, other); }), at < order.length ? () => { history.replaceState(null, "", erpHash(name, order[at])); open(order[at]); } : null));
  };
  open(erpCopies().find((erp) => erp.id === id) ?? null);
  return holder;
}

// The connection of an ERP plugin. Each plugin keeps its own, and only the current one is the main ERP.
const erpConnectionOf = (overview, packageId) => [overview.connection, ...overview.parked].find((saved) => saved?.package === packageId) ?? null;

// Each request that an ERP plugin may send, as its purpose and destination.
const erpRequests = (adapter, origin) => (adapter?.endpoints ?? []).map((endpoint) => [ERP_OPERATIONS[endpoint.operation],
  `${endpoint.method} ${origin.replace(/\/$/, "")}${endpoint.path}${endpoint.queryFields?.length ? tr` · Query values: ${[...endpoint.queryFields].sort().join(", ")}` : ""}`]);

// The setup page of an ERP plugin.
function erpSetup(packageId, plugin) {
  const org = currentOrg;
  const wrap = h("div", { class: "content plugin-setup" }, h("p", { class: "muted" }, tr("Loading…")));
  wrap.headActions = h("div");
  // What the person entered in the form on screen but has not saved.
  let unsaved = () => ({});
  // The browser reports a change when it removes a field that somebody is typing in. That must not save it.
  let redrawing = false;
  const draw = (...args) => { redrawing = true; try { build(...args); } finally { redrawing = false; } };
  const build = (overview, message, kept = {}) => {
    if (org !== currentOrg) return;
    const { adapters, connection: current, parked } = overview;
    const adapter = adapters.find((a) => a.id === packageId);
    const connection = erpConnectionOf(overview, packageId);
    // Mappings, bank data and the sync belong to the current connection.
    const isCurrent = !!connection && connection === current;
    const nameOf = (saved) => adapters.find((a) => a.id === saved.package)?.name || saved.package;
    const other = [current, ...parked].filter((saved) => saved && saved !== connection);
    const copies = !!connection?.copies;
    // The other pages show a choice of ERP if one gets copies.
    if (S.state) Object.assign(S.state, { erpConnection: !!current, erp: current && { id: current.id, name: nameOf(current) },
      erpCopies: parked.filter((saved) => saved.copies).map((saved) => ({ id: saved.id, name: nameOf(saved) })) });
    const isOn = (saved) => ["enabled", "approval_required"].includes(saved?.status);
    // Turning this one on needs a confirmation if that ends something. Unattended sync collects invoices even while its connection is off.
    const replaced = !isCurrent && (isOn(current) || current?.unattended) ? current : null;
    wrap.headActions.replaceChildren();
    if (!adapter && !connection) { wrap.replaceChildren(...pluginMissing("erp", packageId)); return; }
    const enabled = connection?.status === "enabled";
    const review = connection?.status === "approval_required";
    const status = setupStatus(message);
    // Every change returns the current settings, so the page never shows an outdated revision.
    const send = (method, path, body, done) => async (event) => {
      const target = event?.currentTarget;
      if (target) target.disabled = true;
      try {
        const overview = await api(method, "/api/erp-connection" + path, body);
        // Redrawing must not discard other input, including any entered during the request.
        draw(overview, done, method === "DELETE" ? {} : unsaved());
      } catch (error) {
        if (org === currentOrg) status.textContent = error.message;
        if (target?.type === "checkbox") target.checked = !target.checked;
      } finally { if (target) target.disabled = false; }
    };
    const origin = inp(kept.settings?.origin ?? connection?.origin.replace(/\/$/, ""), { "aria-label": tr("ERP address"), placeholder: "https://erp.example.com" });
    const company = inp(kept.settings?.company ?? connection?.company, { "aria-label": tr("Company") });
    const keyLabel = adapter?.authorization === "token" ? tr("API key and secret") : tr("API key");
    const credential = h("input", { type: "password", autocomplete: "new-password", "aria-label": keyLabel, value: kept.credential, placeholder: connection?.credential_saved ? tr("Saved. Enter a new one to replace it.") : "" });
    // Fills in the ID, so that nobody has to know it. Typing stays possible.
    const companyChoice = h("div", { class: "setup-test" }), companyNote = h("p", { class: "small muted", role: "status" });
    const asked = () => JSON.stringify([origin.value, credential.value]);
    let picker = null, listed = [];
    const dropChoices = () => { picker = null; companyChoice.replaceChildren(); };
    const matchPicker = () => { if (picker) picker.value = listed.some(({ id }) => id === company.value.trim()) ? company.value.trim() : ""; };
    const choices = (found) => {
      listed = found;
      picker = sel("", [["", tr("Choose a company")], ...found.map(({ id, label }) => [id, label === id ? label : `${label} (${id})`])], { "aria-label": tr("Companies in the ERP") });
      picker.onchange = () => { if (picker.value) { company.value = picker.value; companyNote.textContent = ""; showLast(); } };
      matchPicker();
      companyChoice.replaceChildren(picker);
    };
    const loadCompanies = h("button", { class: "btn", type: "button", onclick: async () => {
      if (org !== currentOrg) return;
      const sent = asked();
      loadCompanies.disabled = true; companyNote.textContent = tr("Loading companies…"); dropChoices();
      try {
        const found = await api("POST", "/api/erp-connection/companies", { package: packageId, package_revision: adapter.package_revision, origin: origin.value, credential: credential.value.trim() || null });
        // The answer belongs to the address and key that it was asked with.
        if (sent !== asked()) { companyNote.textContent = tr("The address or key changed. Load the companies again."); return; }
        if (found.length === 1 && !company.value.trim()) { company.value = found[0].id; showLast(); }
        companyNote.textContent = !found.length ? tr("The account cannot use any company. Give it access to one in the ERP.")
          : company.value.trim() && !found.some(({ id }) => id === company.value.trim()) ? tr`“${company.value.trim()}” is not one of these companies. Choose one.` : "";
        if (found.length) choices(found);
      } catch (error) {
        if (sent !== asked()) { companyNote.textContent = tr("The address or key changed. Load the companies again."); return; }
        const missing = error.data?.outcome === "endpoint_missing" || error.data?.http_status === 417;
        companyNote.textContent = missing ? tr("The ERP does not offer this list. Check the address, and install or update the BillCraft module there. You can also enter the company yourself.") : erpFailure(error);
      }
      finally { loadCompanies.disabled = false; wrap.saveForm?.update(); }
    } }, tr("Load companies"));
    const canList = adapter?.endpoints?.some((endpoint) => endpoint.operation === "list_companies");
    const movedAddress = () => origin.value.trim().replace(/\/$/, "") !== connection.origin.replace(/\/$/, "");
    const edited = () => !connection || company.value.trim() !== connection.company || movedAddress();
    let links = () => undefined;
    unsaved = () => ({ settings: edited() ? { origin: origin.value, company: company.value } : null, credential: credential.value, links: links() });
    const store = async () => {
      const sent = { origin: origin.value, company: company.value, credential: credential.value };
      const rest = (credentialSaved) => ({
        settings: origin.value !== sent.origin || company.value !== sent.company ? { origin: origin.value, company: company.value } : null,
        credential: credentialSaved && credential.value === sent.credential ? "" : credential.value,
        links: links(),
      });
      let overview;
      try {
        if (edited()) overview = await api("PUT", "/api/erp-connection", { revision: connection?.revision ?? null, package: packageId, origin: sent.origin, company: sent.company });
        if (sent.credential.trim()) overview = await api("PUT", "/api/erp-connection/credential", { revision: (overview ? erpConnectionOf(overview, packageId) : connection).revision, credential: sent.credential });
        const saved = erpConnectionOf(overview, packageId);
        draw(overview, saved.status === "enabled" ? tr("Saved")
          : !saved.credential_saved ? tr`Saved. Enter the ${keyLabel} next.`
          : saved.status === "approval_required" ? tr("Saved, but the connection is not in use. Approve it below to use it.")
          : enabled ? tr("Saved. Turn the connection on again to use it.")
          : tr("Saved, but the connection is still off. Select Turn on to use it."), rest(true));
      } catch (error) {
        // The settings can be saved even if the credential was refused.
        if (overview) draw(overview, tr`The settings were saved, but not the ${keyLabel}: ${error.message}`, rest(false));
        else if (org === currentOrg) status.textContent = error.message;
      }
    };
    const save = () => {
      if (!(connection && movedAddress())) return store();
      confirmBox(tr("Connect another ERP"), tr`BillCraft treats another address as a new ERP. It deletes the saved key and mappings of ${adapter.name}, and turns this connection off.`, tr("Continue"), () => store());
    };
    // Later steps use the saved settings, so they must match what the person sees.
    const afterSaving = (action) => (event) => {
      if (edited() || credential.value.trim()) { status.textContent = tr("Save the connection first."); return; }
      return action(event);
    };
    const result = h("div", { class: "setup-test" });
    const changed = () => connection ? edited() || !!credential.value.trim() : [origin, company, credential].some((input) => input.value.trim());
    // A result does not describe values that were entered later.
    const lastTried = keptTest("erp", [connection, adapter?.package_revision]);
    const showLast = () => {
      const last = !changed() && (lastTried.details || connection?.last_test);
      result.replaceChildren(...(last ? erpTestResult(last, packageId, connection?.company, !connection?.credential_expires_at && keyLabel).filter(Boolean) : []));
    };
    company.oninput = () => { matchPicker(); if (picker?.value) companyNote.textContent = ""; showLast(); };
    origin.oninput = credential.oninput = () => { dropChoices(); companyNote.textContent = ""; showLast(); };
    showLast();
    const test = async () => {
      if (org !== currentOrg) throw new Error(tr("The organization changed, so nothing was tested."));
      // BillCraft remembers only the test of a connection that is on.
      if (enabled && !changed()) {
        const overview = await api("POST", "/api/erp-connection/test", { revision: connection.revision });
        draw(overview, tr("Test finished"), unsaved());
        return tr("Test finished");
      }
      const values = () => ({ origin: origin.value, company: company.value, credential: credential.value.trim() || null });
      const sent = values();
      const tried = await api("POST", "/api/erp-connection/try", { package: packageId, package_revision: adapter.package_revision, ...sent });
      if (JSON.stringify(sent) === JSON.stringify(values())) {
        if (!changed()) lastTried.details = tried;
        result.replaceChildren(...erpTestResult(tried, packageId, sent.company, (changed() || !connection?.credential_expires_at) && keyLabel).filter(Boolean));
      }
      if (tried.outcome !== "connected") throw new Error(tr("The test failed."));
      if (tried.health && tried.health.state !== "ready") throw new Error(tr("The credential works, but the ERP reports a problem."));
      return ERP_OUTCOMES.connected;
    };
    const bar = adapter && saveBar(wrap, {
      changed, save, test, kept: lastTried, tested: () => [origin.value, company.value],
      // Without a key there is nothing to try, and another address does not keep the saved one.
      connection: () => credential.value.trim() || connection?.credential_saved && edited() && !movedAddress()
        ? [origin.value, company.value, credential.value] : null,
    });
    if (bar) wrap.headActions.replaceChildren(bar);
    const live = enabled && connection.live ? h("div", {}, erpLiveState(connection.live)) : null;
    const follow = async () => {
      if (!live?.isConnected || org !== currentOrg) return;
      const now = await api("GET", "/api/erp-connection").catch(() => null);
      const own = now && erpConnectionOf(now, packageId);
      if (!live.isConnected || org !== currentOrg) return;
      // Turned off elsewhere, or by a rejected credential.
      if (now && own?.revision !== connection.revision) return draw(now, tr("The connection was changed"), unsaved());
      if (own?.live) {
        live.replaceChildren(...erpLiveState(own.live));
        share?.follow(own.live.overview);
      }
      setTimeout(follow, 5000);
    };
    if (live) setTimeout(follow, connection.live.status?.condition === "connected" ? 5000 : 1500);
    const uploads = live ? checkbox(tr("Accept PDFs uploaded in the ERP"), connection.live.uploads,
      tr("People who enter vendor bills in the ERP can send PDFs to this organization's Inbox. BillCraft fetches them and reports the result. Nothing is accepted without your review."), true) : null;
    if (uploads) uploads.input.onchange = (event) => send("PUT", "/requests", { revision: connection.revision, uploads: !connection.live.uploads },
      connection.live.uploads ? tr("Uploads from the ERP are off") : tr("Uploads from the ERP are on"))(event);
    const linking = live ? checkbox(tr("Let people link invoices in the ERP"), connection.live.links,
      tr("The BillCraft page in the ERP then lists accepted invoices without an ERP record, with vendor, number, dates and total, next to ERP invoices that may be the same. People with the right to change the company's vendor bills link them there. BillCraft creates nothing in the ERP, and never links by itself."), true) : null;
    if (linking) linking.input.onchange = (event) => send("PUT", "/requests", { revision: connection.revision, links: !connection.live.links },
      connection.live.links ? tr("Links from the ERP are off") : tr("Links from the ERP are on"))(event);
    const vendors = live && connection.live.vendors != null ? checkbox(tr("Sync vendors with the ERP"), connection.live.vendors,
      tr("Name, address, tax IDs, email and website of linked vendors then stay the same on both sides. Changed bank details always wait for a person. Nothing changes until you start the sync of a vendor under ERP Vendors. People with the right to change vendors in the ERP see the details of all vendors of this organization there, including bank details."), true) : null;
    if (vendors) vendors.input.onchange = (event) => send("PUT", "/requests", { revision: connection.revision, vendors: !connection.live.vendors },
      connection.live.vendors ? tr("The vendor sync is off") : tr("The vendor sync is on. Start it under ERP Vendors"))(event);
    const share = live && connection.live.overview ? erpOverviewSetting(connection.live.overview, (enabled, address, done) => (event) =>
      redrawing ? undefined : send("PUT", "/overview", { revision: connection.revision, enabled, address }, done)(event), kept?.links) : null;
    links = () => share?.typed();
    const button = (label, onclick, kind = "") => h("button", { class: `btn ${kind}`, onclick }, label);
    const address = connection?.origin.replace(/\/$/, "") ?? "";
    const requests = erpRequests(adapter, address);
    // Before the approval, every request must be visible.
    const folded = enabled && requests.length > 4 ? requests.splice(3) : [];
    // Without the plugin, unattended sync still queues invoices, so it must be possible to turn it off.
    const unattended = connection && (adapter || connection.unattended) ? checkbox(tr("Send accepted invoices automatically"), connection.unattended,
      !adapter && isCurrent ? tr("While this is on, accepted invoices wait for the plugin and can be sent once it is installed and approved. You need the plugin to turn this on again.")
        : !isCurrent && !copies && connection.unattended ? tr("This applies again once this ERP is on. Until then, accepted invoices do not wait for it.")
        : connection.unattended || connection.can_sync_unattended ? tr("Unattended sync sends invoices accepted from now on as drafts, and updates drafts that nobody edited in the ERP. Possible duplicates wait for your review.")
        : enabled ? tr("This plugin cannot update drafts and read them back, so you send drafts yourself.") : tr("Available after you turn the connection on."), true) : null;
    if (unattended) {
      unattended.input.disabled = !connection.unattended && !(enabled && connection.can_sync_unattended);
      unattended.input.onchange = (event) => send("PUT", "/unattended", { revision: connection.revision, unattended: !connection.unattended },
        connection.unattended ? tr("Unattended sync is off") : tr("Unattended sync is on"))(event);
    }
    const sendCopies = (event) => {
      const start = send("PUT", "/enabled", { enabled: true, revision: connection?.revision, package_revision: adapter.package_revision, copies: true }, tr`${adapter.name} gets copies`);
      if (copies) return start(event);
      confirmBox(tr`Use ${adapter.name} for copies`, tr`${nameOf(current)} stays the main ERP. ${adapter.name} also gets drafts of accepted invoices, updates of these drafts and the PDFs, with its own mappings. BillCraft reads no payments, bank data or vendor changes from it. Nothing is sent until you turn on “Send accepted invoices automatically” or send invoices yourself.`,
        tr("Use for copies"), () => start());
    };
    const turnOn = (event) => {
      const start = send("PUT", "/enabled", { enabled: true, revision: connection?.revision, package_revision: adapter.package_revision, turns_off: replaced?.id ?? null }, replaced
        ? tr`${adapter.name} is on, and ${nameOf(replaced)} is off` : tr("The connection is on"));
      if (!replaced) return start(event);
      const name = nameOf(replaced);
      confirmBox(tr`Switch to ${adapter.name}`, [
        isOn(replaced) ? tr`An organization has one main ERP, so this turns ${name} off.` : tr`${name} is off already.`,
        tr("It keeps its settings, key, mappings and linked invoices, and you can switch back."),
        tr`Invoices that wait for ${name} now, and those accepted before you switch back, are not sent there automatically. After switching back, send them under ERP Sync → Preview existing invoices.`,
        replaced.live?.vendors ? tr("Its vendor sync also has to be started again for each vendor.") : null,
      ].filter(Boolean).join(" "),
        tr`Switch to ${adapter.name}`, () => start());
    };
    wrap.replaceChildren(...setupLayout({
      name: adapter?.name || packageId, website: plugin?.homepage, description: pluginText(plugin?.definition?.description, plugin?.definition),
      meta: [tr`Organization: ${S.state?.organization || tr("this organization")}`, "ERP", adapter ? tr`Version ${displayVersion(adapter.version)}` : null],
      state: enabled ? [copies ? tr("On as second ERP") : tr("On"), "on"] : review ? [tr("Needs approval"), "warn"] : connection ? [tr("Off"), ""] : [tr("Not set up"), "", "unset"],
      action: enabled || review || copies ? button(enabled || review ? tr("Turn off") : tr("Stop copies"), send("PUT", "/enabled", { enabled: false, revision: connection.revision }, tr("The connection is off"))) : null,
      status,
    },
    connection?.status === "adapter_missing" ? h("div", { class: "row" }, pluginMissing("erp", packageId, tr("Install it again to use the connection. The settings stay."))) : null,
    connection && !enabled && ERP_STATUS[connection.status] ? h("p", { class: "notice" }, ERP_STATUS[connection.status]) : null,
    copies && !enabled && !review ? h("p", { class: "notice" }, tr("The copies are paused. If you stopped them, a transfer to this ERP was still open. Turn the copies on again, wait for the transfer or decide about it in the invoice details, and then stop them.")) : null,
    other.map((saved) => h("p", { class: "notice" }, isOn(saved) ? tr`${nameOf(saved)} is on in this organization. ${saved.copies ? tr("It gets copies of the invoices.") : copies ? tr`It is the main ERP, and ${adapter?.name || packageId} gets copies of the invoices.`
      : tr`You can set up ${adapter?.name || packageId} without changing it. Then either use it for copies of the invoices, or switch to it, which turns ${nameOf(saved)} off.`}`
      : tr`${nameOf(saved)} is also set up in this organization, but off. Its settings stay.`)),
    adapter ? setupSection("connection",
      field(tr("ERP address"), origin, tr("The address where you open the ERP, starting with https://.")),
      field(keyLabel, secretField(credential), tr`${adapter.authorization === "token" ? tr("Enter it as key:secret, without “token”.") : tr("Enter it without “Bearer”.")} Use an ERP account with access to this company only.`),
      erpKeyDate(connection?.credential_expires_at, keyLabel),
      field(tr("Company"), h("div", {}, h("div", { class: "row" }, company, canList ? loadCompanies : null), companyNote, companyChoice),
        `${ERP_COMPANY_HINTS[packageId] ?? tr("The company's ID or name, as the ERP identifies it.")}${canList ? tr(" Load companies shows the ones that the account can use, and fills this in.") : ""}`),
      h("div", { class: "row" },
        connection?.credential_saved ? button(tr`Remove ${keyLabel}`, send("PUT", "/credential", { revision: connection.revision, credential: null }, tr`The ${keyLabel} was removed and the connection is off`)) : null),
      bar.testRow, result) : null,
    adapter ? setupSection("requests", setupRequests(requests),
      folded.length ? h("details", {}, h("summary", {}, tr`Show ${folded.length} more requests`), setupRequests(folded)) : null) : null,
    unattended ? setupSection("options", unattended,
      adapter && (isCurrent || copies) && h("div", { class: "row" }, h("a", { class: "btn", href: erpHash("erp-mappings", copies && connection) }, tr("Map vendors and tags")), h("a", { class: "btn", href: erpHash("erp-sync", copies && connection) }, tr("Open ERP Sync")), isCurrent && h("a", { class: "btn", href: "#/settings/erp-bank" }, tr("Open bank data")))) : null,
    live ? setupSection("live", live, uploads, linking, vendors, share) : null,
    adapter && (!enabled || copies) ? setupSection("enable", h("div", { class: "row" },
      copies && !enabled ? button(review ? tr("Approve and turn on for copies") : tr("Turn on for copies"), afterSaving(sendCopies), "primary") : null,
      button(copies ? tr("Switch to this ERP") : review ? tr("Approve and turn on") : tr("Turn on"), afterSaving(turnOn), copies ? "" : "primary"),
      connection && current && !isCurrent && !copies ? button(tr("Use for copies"), afterSaving(sendCopies)) : null)) : null,
    setupSection("remove", h("p", { class: "muted" }, tr("Records in the ERP stay unchanged.")), h("div", { class: "row" },
      connection ? button(tr("Remove connection"), () => confirmBox(tr("Remove ERP connection"), tr`Remove the connection of ${adapter?.name || packageId}, its key and its mappings? Records in the ERP stay unchanged.`, tr("Remove"),
        () => send("DELETE", "", { revision: connection.revision }, tr("Connection removed"))()), "danger") : null,
      plugin ? button(tr("Delete plugin"), () => deletePlugin(plugin), "danger") : h("a", { class: "btn", href: "#/settings/plugins/erp" }, tr("Browse ERP plugins"))))));
  };
  api("GET", "/api/erp-connection").then((overview) => draw(overview), (error) => {
    if (org === currentOrg) wrap.replaceChildren(h("p", { class: "notice" }, error.message));
  });
  return wrap;
}

const erpFailure = (error) => error.data?.outcome
  ? ERP_OUTCOMES[error.data.outcome] + (error.data.http_status ? ` (HTTP ${error.data.http_status})` : "") : error.message;
const erpRecord = (record) => h("span", {}, record.url ? h("a", { href: record.url, target: "_blank", rel: "noreferrer" }, record.label) : record.label,
  h("span", { class: "muted small" }, ` · ${[record.detail, record.id].filter(Boolean).join(" · ")}`));

// What the ERP says about a vendor or tag, as one phrase.
function erpResolution(found) {
  return ({
    mapped: () => tr`Mapped to ${found.record.label}`,
    unmapped: () => tr("Not mapped to an ERP record"),
    deleted: () => tr`“${found.label}” no longer exists in the ERP`,
    regrouped: () => tr("The tag's group was deleted. Confirm the ERP record again"),
    suggested: () => tr`The ERP suggests “${found.record.label}”. Confirm it or choose another record`,
    ambiguous: () => tr`${found.records.length} ERP records match. Choose one`,
    unsupported: () => tr("The ERP adapter cannot check this"),
  })[found.status]();
}

function erpMappings(erp, picker) {
  const org = currentOrg;
  const status = h("p", { class: "small", role: "status" }, "");
  const list = h("div", {}, h("p", { class: "muted" }, tr("Loading…")));
  let listing = null, found = { vendors: {}, tags: {} }, checking = 0;
  const show = (reply, message = "") => {
    if (org !== currentOrg) return;
    listing = reply; status.textContent = message; draw();
  };
  const failed = (error) => { if (org === currentOrg) status.textContent = erpFailure(error); };
  // Vendors need one request each, so they are only checked when someone asks for it.
  const check = async (withVendors) => {
    const run = ++checking;
    const tags = listing.tags.map((tag) => tag.id);
    const vendors = withVendors ? listing.vendors.filter((vendor) => vendor.target).map((vendor) => vendor.id) : [];
    const parts = [];
    for (let at = 0; at < tags.length; at += 100) parts.push({ vendors: [], tags: tags.slice(at, at + 100) });
    for (let at = 0; at < vendors.length; at += 20) parts.push({ vendors: vendors.slice(at, at + 20), tags: [] });
    try {
      for (const [index, part] of parts.entries()) {
        status.textContent = tr`Checking in the ERP… ${index + 1} of ${parts.length}`;
        const reply = await api("POST", "/api/erp-mappings/check", { revision: listing.revision, ...part });
        if (org !== currentOrg || run !== checking) return;
        Object.assign(found.vendors, reply.vendors); Object.assign(found.tags, reply.tags);
        draw();
      }
      status.textContent = withVendors ? tr("Mappings checked") : "";
    } catch (error) { if (run === checking) failed(error); }
  };
  // Drafts that were sent without the tag can receive it now.
  const offerUpdates = async () => {
    const sync = await api("GET", erpPath("/api/erp-sync", erp)).catch(() => null);
    const count = sync?.unattended ? 0 : sync?.links.filter((link) => link.can_send && link.changes.some((change) => change.field === "tags")).length;
    if (count && org === currentOrg) status.replaceChildren(trn(count, "{0} draft was sent with other tags.", "{0} drafts were sent with other tags.", count), " ", h("a", { href: erpHash("erp-sync", erp) }, tr("Review and update")));
  };
  const save = async (kind, item, target) => {
    const reply = await api("PUT", "/api/erp-mappings", { revision: listing.revision, subject: kind, id: item.id, target })
      .catch((error) => { throw new Error(erpFailure(error)); });
    // A check that is still running may answer for the previous record.
    checking++;
    delete found[kind + "s"][item.id];
    show(reply, target ? tr`${item.name} is mapped` : tr`${item.name} is no longer mapped`);
    if (target && kind === "tag") offerUpdates();
  };
  const choose = (kind, item, resolution) => {
    const text = inp(item.name, { "aria-label": tr("Search the ERP"), placeholder: tr("Leave empty to list all") });
    const results = h("div", { class: "rows", style: "margin-top:10px" });
    const note = h("p", { class: "small muted", role: "status" });
    let close, searches = 0;
    const pick = (record) => async (event) => {
      const target = event.currentTarget;
      target.disabled = true;
      try { await save(kind, item, record.id); close(); } catch (error) { note.textContent = error.message; target.disabled = false; }
    };
    const offer = (records) => results.replaceChildren(...records.map((record) => h("div", { class: "rowi" }, h("div", { class: "t" }, erpRecord(record)), h("button", { class: "btn sm", onclick: pick(record) }, tr("Choose")))));
    const search = async () => {
      const run = ++searches;
      note.textContent = tr("Searching…");
      try {
        const reply = await api("POST", "/api/erp-mappings/search", { revision: listing.revision, subject: kind, text: text.value });
        if (run !== searches) return;
        offer(reply.items);
        note.textContent = !reply.items.length ? tr("Nothing found. Try a shorter text.") : reply.more ? tr("There are more matches. Enter a longer text to narrow them down.") : "";
      } catch (error) { if (run === searches) note.textContent = erpFailure(error); }
    };
    text.addEventListener?.("keydown", (event) => { if (event.key === "Enter") search(); });
    const matching = resolution?.status === "ambiguous" ? resolution.records : resolution?.status === "suggested" ? [resolution.record] : [];
    offer(matching);
    if (matching.length) note.textContent = tr("The ERP links these records to the tag. You can also search for another one.");
    close = modal(tr`ERP record for ${item.name}`, [
      field(kind === "vendor" ? tr("Search ERP vendors") : tr("Search ERP records for tags"), h("div", { class: "row", style: "flex-wrap:nowrap" }, text, h("button", { class: "btn", onclick: search }, tr("Search")))),
      note, results], []);
    if (!matching.length) search();
  };
  const exclude = (tag) => async (event) => {
    const input = event.target;
    input.disabled = true;
    try { show(await api("PUT", "/api/erp-mappings/exclusion", { tag: tag.id, excluded: input.checked, ...(erp && { connection: erp.id }) }), tr("Saved")); }
    catch (error) { input.checked = tag.excluded; input.disabled = false; failed(error); }
  };
  const REQUIRED = { optional: tr("Invoices are sent without this tag unless it is mapped"), warning: tr("Warns unless it is mapped"), error: tr("Blocks its invoices unless it is mapped") };
  const draw = () => {
    const connected = !!listing.revision;
    const state = (kind, item) => {
      const resolution = found[kind + "s"][item.id];
      if (resolution) return resolution;
      if (item.regrouped) return { status: "regrouped" };
      return item.target ? { status: "mapped", record: item.target } : { status: "unmapped" };
    };
    const row = (kind) => (item) => {
      const resolution = state(kind, item);
      const about = kind === "tag" ? `${item.group ? `${item.group} · ` : ""}${item.excluded ? tr("Its invoices stay out of the ERP") : REQUIRED[item.requirement]}` : null;
      return h("div", { class: "rowi" },
        h("div", { class: "t" }, h("div", {}, h("b", {}, item.name)),
          h("div", { class: "d" }, resolution.status === "mapped" ? [tr("Mapped to "), erpRecord(resolution.record)] : erpResolution(resolution)),
          about ? h("div", { class: "d" }, about) : null),
        kind === "tag" ? h("label", { class: "small" }, trParts`${h("input", { type: "checkbox", checked: item.excluded, "aria-label": tr`Exclude invoices tagged ${item.name}`, onchange: exclude(item) })} Exclude`) : null,
        connected ? h("button", { class: "btn sm", "aria-label": tr`Choose the ERP record for ${item.name}`, onclick: () => choose(kind, item, resolution) }, item.target ? tr("Change") : tr("Choose")) : null,
        connected && item.target ? h("button", { class: "btn sm ghost", "aria-label": tr`Remove the mapping of ${item.name}`, onclick: () => save(kind, item, null).catch(failed) }, tr("Remove")) : null);
    };
    const sections = (kind, items, empty) => {
      const groups = [[tr("Several ERP records match"), ["ambiguous"]], [tr("Needs attention"), ["deleted", "regrouped", "suggested", "unsupported"]], [tr("Not mapped"), ["unmapped"]], [tr("Mapped"), ["mapped"]]];
      const parts = groups.map(([title, states]) => [title, items.filter((item) => states.includes(state(kind, item).status))]).filter(([, rows]) => rows.length);
      return parts.length ? parts.map(([title, rows]) => [h("h3", {}, `${title} (${rows.length})`), h("div", { class: "rows" }, rows.map(row(kind)))]) : h("p", { class: "muted" }, empty);
    };
    list.replaceChildren(...[
      connected ? h("div", { class: "row" }, h("span", { class: "muted small" }, tr`${listing.erp} · Company: ${listing.company}`), h("span", { class: "spacer" }), h("button", { "data-reads": true, class: "btn", onclick: () => check(true) }, tr("Check mappings")))
        : h("p", { class: "notice" }, trParts`This organization has no ERP connection. ${adminLink("#/settings/erp", tr("Connect an ERP"))} to map vendors and tags.`),
      h("h2", {}, tr("Tags")),
      h("p", { class: "muted small" }, tr("Exclude keeps all invoices with the tag out of the ERP, for example Private. Exports are not affected.")),
      sections("tag", listing.tags, tr("No tags yet.")),
      h("h2", {}, tr("Vendors")),
      h("p", { class: "muted small" }, tr("An invoice can only be sent if its vendor is mapped.")),
      sections("vendor", listing.vendors, tr("No vendors yet.")),
    ].flat(Infinity).filter(Boolean));
  };
  api("GET", erpPath("/api/erp-mappings", erp)).then((reply) => {
    show(reply);
    if (org === currentOrg && reply.revision && reply.tags.length) return check(false);
  }, (error) => { if (org === currentOrg) list.replaceChildren(h("p", { class: "notice" }, error.message)); });
  return h("div", { class: "content", style: "max-width:900px" },
    h("p", { class: "muted" }, tr("Choose which ERP record each vendor and tag belongs to. BillCraft saves the record's ID, so you can rename either side.")), picker, status, lockedUnless(may("mappings:change"), list));
}

const ERP_PREVIEW = {
  blocked: [tr("Blocked"), "red"], warning: [tr("Ready with warnings"), "amber"], ready: [tr("Ready"), "green"],
  in_erp: [tr("Already in the ERP"), ""], excluded: [tr("Excluded"), ""],
};
const ERP_PAYMENT = { iban: "IBAN", reference: tr("payment reference") };

// Why an invoice has its status in the preview.
function erpFinding(found) {
  const records = () => found.records.map((record, index) => [index ? ", " : "", record.url ? h("a", { href: record.url, target: "_blank", rel: "noreferrer" }, record.id) : record.id, ` (${record.kind === "credit_note" ? `${tr("credit note")}, ` : ""}${STATES[record.state] || record.state})`]);
  const tag = () => {
    const effect = found.level === "blocked" ? "" : tr(" The invoice is sent without this tag.");
    const matches = found.resolution.status === "ambiguous" ? ` (${found.resolution.records.map((record) => `${record.label} · ${record.id}`).join(", ")})` : "";
    const resolution = erpResolution(found.resolution) + matches;
    return found.group ? tr`Tag ${found.tag} in ${found.group}: ${resolution}.${effect}` : tr`Tag ${found.tag}: ${resolution}.${effect}`;
  };
  return ({
    test_invoice: () => tr("This is a test invoice. The integration that made it does not allow exports or the ERP."),
    excluded_by_tag: () => tr`Excluded by the tag ${found.tag}.`,
    deleted: () => tr("The invoice is in Recently Deleted."),
    not_accepted: () => tr("Accept the invoice in the Inbox first."),
    unsupported_type: () => tr`${TYPE_LABELS[found.document_type] || found.document_type} is not supported. Only invoices and credit notes from suppliers can be sent.`,
    credit_notes_unsupported: () => tr("The installed ERP connector cannot create credit notes. Update it and the BillCraft module in the ERP."),
    shares_unsupported: () => tr("The installed ERP connector cannot divide an invoice. Update it and the BillCraft module in the ERP. Nothing was sent."),
    shares_mismatch: () => tr("The shares do not add up to the total of the invoice. Divide it again."),
    shares: () => tr`Divided by ${found.group}: ${found.parts.map((part) => `${part.record || part.tag} ${percentText(part.percent)} = ${exactMoney(part.total)}`).join(", ")}.`,
    negative_total: () => tr("An invoice with a negative total cannot be sent. If it is a credit note, change its type to Credit Note."),
    type_question: () => tr("This may be a credit note. Open the invoice and answer the question."),
    number_not_checked: () => tr("BillCraft still reads the PDF text to check whether this invoice is already here."),
    same_invoice: () => tr("Another document seems to be the same invoice. Open the invoice and compare them."),
    type_not_checked: () => tr("BillCraft still reads the PDF text to check whether this is a credit note."),
    awaiting_text: () => tr("Tagging rules are still waiting for the PDF text."),
    undecided_rules: () => found.exclusion ? tr`The PDF text could not be read completely, so a tagging rule could not decide whether to add ${found.exclusion}, which excludes invoices.`
      : tr("The PDF text could not be read completely, so tagging rules may have missed a tag. Check the tags."),
    missing_number: () => tr("The invoice number is missing."),
    missing_date: () => tr("The invoice date is missing."),
    missing_total: () => tr("The total is missing."),
    missing_currency: () => tr("The currency is missing."),
    unclear_tax_signs: () => tr("The tax of this credit note is negative. It is unclear whether that corrects an earlier tax. Enter the subtotal or the taxable base, so that BillCraft can tell."),
    invalid_tax_or_subtotal: () => tr("The saved subtotal or tax details cannot be sent as exact ERP amounts. Check these values in the invoice."),
    missing_vendor: () => tr("Choose a vendor for the invoice."),
    missing_group: () => tr`A tag from ${found.group} is missing.`,
    vendor: () => tr`Vendor: ${erpResolution(found.resolution)}.`,
    tag,
    in_erp: () => [tr("The ERP already has this invoice: "), records()],
    same_number: () => [tr("The ERP has an invoice with this number from this vendor: "), records()],
    duplicates_not_checked: () => tr("The ERP adapter cannot check for duplicates."),
    ambiguous_payment: () => tr`Several values for the ${ERP_PAYMENT[found.field]}: ${found.values.join(", ")}. Review the payment details.`,
    unreviewed_payment: () => tr`The ${ERP_PAYMENT[found.field]} ${found.value} was found but not reviewed.`,
  })[found.code]?.() ?? found.code;
}

async function erpPreview(ids, erp = null) {
  const org = currentOrg;
  const { revision } = await api("GET", erpPath("/api/erp-mappings", erp));
  if (org !== currentOrg) return;
  if (!revision) return needsSettings(tr("Connect an ERP first"), "#/settings/erp");
  const progress = h("p", { role: "status" }, "");
  const results = h("div", {});
  const rows = [];
  const selected = new Set();
  let checked = false;
  let sending = false;
  const send = h("button", { class: "btn primary", disabled: true, hidden: true, onclick: async () => {
    if (org !== currentOrg || !checked || sending || !selected.size) return;
    sending = true;
    update();
    let queued = 0;
    const tokens = [...selected];
    try {
      for (let at = 0; at < tokens.length; at += 20) {
        if (org !== currentOrg || !progress.isConnected) break;
        const batch = tokens.slice(at, at + 20);
        const transfers = await api("POST", "/api/erp-transfers", { tokens: batch });
        queued += transfers.length;
        batch.forEach((token) => selected.delete(token));
        for (const row of rows.filter((row) => batch.includes(row.transfer_token))) {
          row.transfer_token = null;
          row.transfer_issue = tr("Queued for the ERP. Open the invoice details for the status.");
        }
        if (org === currentOrg) {
          document.querySelectorAll(".erp-transfer").forEach((panel) => panel.dispatchEvent(new Event("erp-transfer-queued")));
        }
        draw();
      }
      progress.textContent = trn(queued, "{0} invoice queued for the ERP.", "{0} invoices queued for the ERP.", queued);
    } catch (error) {
      progress.className = "notice";
      progress.textContent = `${queued ? tr`${queued} queued. ` : ""}${error.message}`;
    } finally { sending = false; draw(); }
  } }, tr("Send drafts to ERP"));
  const linked = (row) => {
    selected.delete(row.transfer_token);
    Object.assign(row, { status: "in_erp", linked: true, transfer_token: null, transfer_issue: tr("Linked. BillCraft changed nothing in the ERP.") });
    if (org === currentOrg) document.querySelectorAll(".erp-link").forEach((panel) => panel.dispatchEvent(new Event("erp-link-changed")));
    draw();
  };
  const update = () => {
    send.hidden = !checked || !rows.some((row) => row.transfer_token);
    send.disabled = !checked || sending || !selected.size;
  };
  const draw = () => {
    results.replaceChildren(...Object.entries(ERP_PREVIEW).flatMap(([status, [label, color]]) => {
      const group = rows.filter((row) => row.status === status);
      return group.length ? [h("h3", {}, `${label} (${group.length})`), h("div", { class: "rows" }, group.map((row) => h("div", { class: "rowi" },
        row.transfer_token ? h("input", { type: "checkbox", checked: selected.has(row.transfer_token), disabled: sending,
          "aria-label": tr`Send ${row.vendor || tr("invoice")} ${row.invoice_number} to ERP`,
          onchange: (event) => {
            if (event.target.checked) selected.add(row.transfer_token);
            else selected.delete(row.transfer_token);
            update();
          } }) : null,
        h("div", { class: "t" }, h("div", {}, h("b", {}, row.vendor || tr("Unknown Vendor")), ` ${row.invoice_number || ""} `, h("span", { class: "muted" }, fmtDate(row.date))),
          row.findings.map((found) => h("div", { class: "d" }, erpFinding(found))),
          row.transfer_issue ? h("div", { class: "d" }, row.transfer_issue) : null, erpAttachButtons(row, revision, linked)),
        h("span", { class: `badge ${color}` }, label))))] : [];
    }));
    update();
  };
  const picker = erpPicker(erp, (other) => { progress.closest(".modal-back").remove(); erpPreview(ids, other).catch(fail); });
  modal(tr("ERP preview"), [h("p", { class: "muted" }, tr("Review the selected invoices before sending them as drafts with their original PDFs.")), picker, progress, results,
    h("div", { class: "row" }, send,
      opens("erp-mappings") ? h("a", { href: erpHash("erp-mappings", erp), onclick: (event) => event.currentTarget.closest(".modal-back").remove() }, tr("Open ERP mappings")) : null)], [], true);
  try {
    for (let at = 0; at < ids.length; at += 10) {
      progress.textContent = tr`Checking ${at + 1}–${Math.min(at + 10, ids.length)} of ${ids.length}…`;
      const reply = await api("POST", "/api/erp-preview", { revision, ids: ids.slice(at, at + 10) });
      if (org !== currentOrg || !progress.isConnected) return;
      rows.push(...reply.invoices);
      reply.invoices.filter((row) => row.transfer_token).forEach((row) => selected.add(row.transfer_token));
      draw();
    }
    checked = true;
    update();
    progress.textContent = trn(rows.length, "{0} invoice was checked.", "{0} invoices were checked.", rows.length);
  } catch (error) {
    const left = ids.length - rows.length;
    progress.className = "notice";
    progress.textContent = trn(left, "The preview stopped: {0} {1} invoice was not checked.", "The preview stopped: {0} {1} invoices were not checked.", erpFailure(error), left);
  }
}

// Existing ERP invoices that a person can link instead of sending a new draft.
function erpAttachButtons(row, revision, done) {
  if (row.linked) return null;
  const records = row.findings.filter((found) => found.code === "same_number" || found.code === "in_erp").flatMap((found) => found.records).filter((record) => record.state !== "cancelled");
  return records.length ? h("div", { class: "row" }, records.map((record) => h("button", { class: "btn sm", onclick: () => confirmBox(
    tr("Link ERP invoice"), tr`Link ${row.vendor || tr("this invoice")} ${row.invoice_number || ""} to the ERP invoice ${record.id}? This changes nothing in the ERP and does not upload the PDF. You can compare both afterwards.`,
    tr("Link"), async () => {
      await api("POST", "/api/erp-links", { revision, document: row.id, record: record.id }).catch((error) => { throw new Error(erpFailure(error)); });
      done(row);
    }) }, tr`Link to ${record.id}`))) : null;
}

const ERP_LINK_STATUS = {
  in_sync: [tr("Draft up to date"), "green"],
  updating: [tr("Updating ERP draft"), "amber"],
  kept: [tr("ERP version kept"), ""],
  changes_not_sent: [tr("Changes not sent"), "amber"],
  blocked: [tr("Draft cannot be updated"), "red"],
  other_kind: [tr("Wrong type in the ERP"), "red"],
  edited: [tr("Edited in the ERP"), "amber"],
  posted: [tr("Posted"), "green"],
  correct_in_erp: [tr("Correct in the ERP"), "red"],
  cancelled: [tr("Cancelled in the ERP"), "red"],
  deleted: [tr("Deleted in the ERP"), "red"],
};
const ERP_ORPHAN = {
  gone: tr("The invoice was permanently deleted in BillCraft."),
  deleted: tr("The invoice is in Recently Deleted."),
  ignored: tr("The invoice is ignored in BillCraft."),
  not_accepted: tr("The invoice is back in the Inbox."),
  excluded: tr("A tag now excludes the invoice from the ERP."),
};
const ERP_KINDS = { invoice: tr("Invoice"), credit_note: tr("Credit note") };
const ERP_FIELDS = {
  kind: tr("Type"), credited_invoice: tr("Credited invoice"),
  vendor: tr("Vendor"), tags: tr("Tags"), shares: tr("Shares"), invoice_number: tr("Invoice number"), invoice_date: tr("Invoice date"), posting_date: tr("Posting date"), due_date: tr("Due date"),
  service_period: tr("Service period"), total: tr("Total"), subtotal: tr("Subtotal"), taxes: tr("Taxes"), payee: tr("Payee"), iban: "IBAN", bic: "BIC", reference: tr("Payment reference"), remittance: tr("Remittance text"),
};

function erpDifferences(title, rows) {
  return rows.length ? [h("div", {}, h("b", {}, title)), h("ul", {}, rows.map((row) => {
    const [before, after] = [row.before, row.after].map((value) => (row.field === "kind" && ERP_KINDS[value]) || value || tr("empty"));
    return h("li", {}, `${ERP_FIELDS[row.field]}: ${before} → ${after}`);
  }))] : null;
}

// The ERP record of an invoice, what differs, and what a person can decide.
function erpLinkContent(link, act) {
  const [label, color] = ERP_LINK_STATUS[link.status];
  const button = (text, action) => h("button", { class: "btn sm", onclick: () => act(link, action) }, text);
  return [
    h("div", { class: "row" }, h("span", { class: `badge ${color}` }, label),
      link.url ? h("a", { href: link.url, target: "_blank", rel: "noreferrer" }, tr("Open in ERP")) : h("span", { class: "muted" }, tr`ERP record ${link.record}`),
      h("span", { class: "muted" }, link.checked_at ? tr`Checked ${new Date(link.checked_at * 1000).toLocaleString(locale)}` : tr("Not checked yet"))),
    link.linked ? h("div", { class: "muted" }, link.linked.person ? tr`Linked in the ERP by ${link.linked.person} on ${new Date(link.linked.at * 1000).toLocaleString(locale)}` : tr`Linked in the ERP on ${new Date(link.linked.at * 1000).toLocaleString(locale)}`) : null,
    link.orphan ? h("div", {}, tr`${ERP_ORPHAN[link.orphan]} The ERP record stays unchanged. Decide in the ERP what happens to it.`) : null,
    link.status === "edited" ? (link.edits.length ? erpDifferences(link.edits_from_sent ? tr("ERP version compared with what BillCraft sent") : tr("Changed in the ERP"), link.edits)
      : h("div", {}, tr("The draft changed in the ERP, but not in a value that BillCraft can compare."))) : null,
    erpDifferences(link.status === "correct_in_erp" ? tr("BillCraft has other values. BillCraft never changes a posted invoice, so correct it in the ERP") : tr("Changes in BillCraft that the ERP does not have"), link.changes),
    link.can_overwrite ? erpDifferences(tr("Overwrite would change in the ERP"), link.overwrite) : null,
    link.status === "other_kind" ? h("div", {}, tr("The type changed after the transfer, and BillCraft cannot change it in the ERP. Delete the draft in the ERP, choose Check now and send it again.")) : null,
    link.findings.map((found) => h("div", { class: "muted" }, erpFinding(found))),
    link.message ? h("div", { class: "muted" }, serverText(link.message)) : null,
    link.problem ? h("div", { class: "muted" }, tr`The last check failed: ${serverText(link.problem)}`) : null,
    h("div", { class: "row" },
      link.can_send ? button(tr("Send changes"), "send") : null,
      link.can_keep ? button(tr("Keep ERP version"), "keep") : null,
      link.can_overwrite ? h("button", { class: "btn sm danger", onclick: () => confirmBox(tr("Overwrite ERP draft"),
        link.overwrite.length ? tr("Replace the values in the ERP draft with those from BillCraft? Changes made in the ERP are lost.") : tr("Send all values from BillCraft again? Changes made in the ERP that BillCraft cannot show may be lost."),
        tr("Overwrite"), () => act(link, "overwrite")) }, tr("Overwrite")) : null,
      link.can_check ? button(tr("Check now"), "check") : null,
      link.attention ? button(tr("Dismiss"), "dismiss") : null),
  ];
}

function erpLinkLine(id, erp = null) {
  const org = currentOrg;
  const path = erpPath(`/api/erp-links/${encodeURIComponent(id)}`, erp);
  const panel = h("div", { class: "erp-link small", hidden: true, role: "status" });
  let timer, last, request = 0;
  const active = () => org === currentOrg && panel.isConnected;
  const show = (link) => {
    panel.hidden = !link;
    const state = JSON.stringify(link);
    if (state !== last) {
      last = state;
      panel.replaceChildren(...(link ? [field(erpLabel(tr("ERP record"), erp), h("div", {}, erpLinkContent(link, act)))] : []));
    }
    if (link?.status === "updating" || link && !link.checked_at) timer = setTimeout(refresh, 3000);
  };
  const act = async (link, action) => {
    if (!active()) return;
    clearTimeout(timer);
    const sequence = ++request;
    try {
      const current = await api("POST", path, { action, version: link.version });
      if (!active() || sequence !== request) return;
      show(current);
      // The answer to a check arrives a moment later.
      if (action === "check") timer = setTimeout(refresh, 2000);
      if (current.status === "updating") document.querySelectorAll(".erp-transfer").forEach((other) => other.dispatchEvent(new Event("erp-transfer-queued")));
    } catch (error) {
      fail(error);
      if (active() && sequence === request) await refresh();
    }
  };
  const refresh = async () => {
    clearTimeout(timer);
    if (!active()) return;
    const sequence = ++request;
    try {
      const link = await api("GET", path);
      if (active() && sequence === request) show(link);
    } catch {
      if (active() && last && sequence === request) timer = setTimeout(refresh, 5000);
    }
  };
  panel.addEventListener("erp-link-changed", refresh);
  queueMicrotask(refresh);
  return panel;
}

// Everything about the ERP that needs a decision, and the transfer of existing invoices.
function erpSync(erp, picker, next) {
  const org = currentOrg;
  const status = h("p", { class: "small", role: "status" }, "");
  const body = h("div", {}, h("p", { class: "muted" }, tr("Loading…")));
  const start = h("input", { type: "date", "aria-label": tr("Only invoices from") });
  const chosen = new Set(), offered = new Set();
  let last, timer, request = 0;
  const active = () => org === currentOrg && body.isConnected;
  const name = (row) => [h("b", {}, row.vendor || tr("Unknown Vendor")), ` ${row.invoice_number || ""} `, row.date ? h("span", { class: "muted" }, fmtDate(row.date)) : null];
  const open = (row) => h("button", { "data-reads": true, class: "btn sm", onclick: () => {
    S.ui.selected = row.document; S.ui.scope = null;
    goToInvoices({ search: row.invoice_number, period: "all", vendor: "", integration: "", tagFilter: [], tagMode: "all", missing: "" });
  } }, tr("Open invoice"));
  const run = async (work, done) => {
    clearTimeout(timer);
    const sequence = ++request;
    try {
      const reply = await work();
      if (!active() || sequence !== request) return;
      status.textContent = typeof done === "function" ? done(reply) : done || "";
      if (reply?.overview || reply?.links) show(reply.overview || reply);
      else await refresh();
    } catch (error) {
      if (!active() || sequence !== request) return;
      status.textContent = erpFailure(error);
      timer = setTimeout(refresh, 5000);
    }
  };
  const act = (link, action) => run(() => api("POST", erpPath(`/api/erp-links/${encodeURIComponent(link.document)}`, erp), { action, version: link.version }), action === "check" ? tr("Checking the ERP record…") : "");
  const section = (title, rows) => rows.length ? [h("h2", {}, `${title} (${rows.length})`), h("div", { class: "rows" }, rows)] : null;
  const backfillRows = (sync, backfill) => {
    const failed = backfill.rows.filter((row) => row.message);
    const group = (status) => backfill.rows.filter((row) => row.preview?.status === status);
    const line = (row, label, color) => h("div", { class: "rowi" },
      row.token ? h("input", { type: "checkbox", checked: chosen.has(row.token), "aria-label": tr`Send ${row.vendor || tr("invoice")} ${row.invoice_number} to ERP`,
        onchange: (event) => { if (event.target.checked) chosen.add(row.token); else chosen.delete(row.token); count(); } }) : null,
      h("div", { class: "t" }, h("div", {}, name(row)), row.message ? h("div", { class: "d" }, serverText(row.message)) : null,
        (row.preview?.findings || []).map((found) => h("div", { class: "d" }, erpFinding(found))),
        row.preview ? erpAttachButtons(row.preview, sync.revision, () => refresh()) : null),
      h("span", { class: `badge ${color}` }, label));
    return [
      failed.length ? [h("h3", {}, tr`Not checked (${failed.length})`), h("div", { class: "rows" }, failed.map((row) => line(row, tr("Not checked"), "red")))] : null,
      Object.entries(ERP_PREVIEW).map(([key, [label, color]]) => {
        const rows = group(key);
        return rows.length ? [h("h3", {}, `${label} (${rows.length})`), h("div", { class: "rows" }, rows.map((row) => line(row, label, color)))] : null;
      }),
    ];
  };
  const send = h("button", { class: "btn primary", onclick: () => {
    const backfill = last.backfill;
    const tokens = backfill.rows.map((row) => row.token).filter((token) => token && chosen.has(token));
    confirmBox(tr("Send existing invoices"), trn(tokens.length, "Send {0} invoice to the ERP as a draft with its original PDF?", "Send {0} invoices to the ERP as drafts with their original PDFs?", tokens.length), tr("Send drafts"),
      () => run(() => api("POST", "/api/erp-backfill/send", { backfill: backfill.id, tokens }),
        (reply) => tr`${reply.queued} queued for the ERP.${reply.changed ? trn(reply.changed, " {0} changed and will be checked again.", " {0} changed and will be checked again.", reply.changed) : ""}`));
  } });
  const count = () => {
    const total = last?.backfill?.rows.filter((row) => row.token && chosen.has(row.token)).length || 0;
    send.disabled = !total || !last.enabled;
    send.replaceChildren(tr`Send ${total} selected`);
  };
  const show = (sync) => {
    if (JSON.stringify(sync) !== JSON.stringify(last)) draw(sync);
    const waiting = sync.active || sync.backfill?.pending || sync.links.some((link) => link.status === "updating");
    timer = setTimeout(refresh, waiting ? 3000 : 15000);
  };
  const draw = (sync) => {
    last = sync;
    if (!sync.revision) {
      body.replaceChildren(h("p", { class: "notice" }, trParts`This organization has no ERP connection. ${adminLink("#/settings/erp", tr("Connect an ERP"))} to send invoices.`));
      return;
    }
    const backfill = sync.backfill;
    // Ready invoices start selected. Those with warnings wait for a person.
    for (const row of backfill?.rows || []) {
      if (row.token && !offered.has(row.token)) {
        offered.add(row.token);
        if (row.preview.status === "ready") chosen.add(row.token);
      }
    }
    count();
    const updates = sync.links.filter((link) => link.can_send);
    body.replaceChildren(...[
      sync.enabled ? null : h("p", { class: "notice" }, trParts`The ERP connection is disabled, so nothing is checked or sent. ${adminLink("#/settings/erp", tr("Open the ERP connection"))}`),
      h("div", { class: "row" },
        h("span", { class: "muted small" }, `${sync.unattended ? tr("Unattended sync is on") : tr("Unattended sync is off")} · ${tr`${sync.linked} linked`} · ${tr`${sync.active} in progress`}`), h("span", { class: "spacer" }),
        updates.length > 1 ? h("button", { class: "btn", onclick: () => run(async () => {
          for (const link of updates) await api("POST", erpPath(`/api/erp-links/${encodeURIComponent(link.document)}`, erp), { action: "send", version: link.version });
        }, tr("Changes queued for the ERP.")) }, tr`Send all ${updates.length} changes`) : null,
        sync.enabled && may("mappings:change") ? h("button", { class: "btn", onclick: () => run(() => api("POST", "/api/erp-sync/check", { revision: sync.revision }), tr("Checking the linked invoices…")) }, tr("Check now")) : null),
      section(tr("Needs a decision"), sync.links.map((link) => h("div", { class: "rowi", "data-entry": link.document }, h("div", { class: "t" }, h("div", {}, name(link)), erpLinkContent(link, act)), link.exists && !link.orphan ? open(link) : null))),
      section(tr("Stopped transfers"), sync.transfers.map((row) => h("div", { class: "rowi", "data-entry": row.document }, h("div", { class: "t" }, h("div", {}, name(row)), h("div", { class: "d" }, ERP_TRANSFER_PHASES[row.transfer.phase][0], row.transfer.error ? `: ${serverText(row.transfer.error)}` : "")), open(row)))),
      section(tr("Waiting to be sent"), sync.waiting.map((row) => h("div", { class: "rowi", "data-entry": row.document }, h("div", { class: "t" }, h("div", {}, name(row)),
        row.findings.map((found) => h("div", { class: "d" }, erpFinding(found))), row.message ? h("div", { class: "d" }, serverText(row.message)) : null),
        h("span", { class: `badge ${row.held ? "amber" : ""}` }, row.held ? tr("Needs review") : tr("Waiting")),
        row.held && sync.enabled ? h("button", { class: "btn sm", onclick: () => erpPreview([row.document], erp).catch(fail) }, tr("ERP preview")) : open(row)))),
      sync.links.length + sync.transfers.length + sync.waiting.length ? null : h("p", { class: "muted" }, tr("Nothing needs a decision.")),
      h("h2", {}, tr("Existing invoices")),
      h("p", { class: "muted small" }, tr("Preview the accepted invoices that the ERP does not have yet. BillCraft sends nothing until you confirm, and you can close this page while it checks.")),
      lockedUnless(may("mappings:change"), backfill ? [
        h("div", { class: "row" },
          h("span", {}, backfill.pending ? tr`Checking… ${backfill.pending} left` : tr`${backfill.rows.length} checked`, backfill.start ? tr` · from ${fmtDate(backfill.start)}` : "", backfill.sent ? tr` · ${backfill.sent} queued` : ""), h("span", { class: "spacer" }),
          h("button", { class: "btn", onclick: () => run(() => api("DELETE", "/api/erp-backfill", { backfill: backfill.id }), tr("Preview closed. Queued invoices are still sent.")) }, tr("Close preview")),
          backfill.rows.some((row) => row.token) ? send : null),
        backfillRows(sync, backfill),
      ] : h("div", { class: "row" }, h("label", {}, trParts`Only invoices from ${start}`),
        h("button", { class: "btn", disabled: !sync.enabled, onclick: () => run(() => api("POST", "/api/erp-backfill", { revision: sync.revision, start: start.value || null }), "") }, tr("Preview existing invoices")))),
    ].flat(Infinity).filter(Boolean));
  };
  const refresh = async () => {
    clearTimeout(timer);
    if (!active()) return;
    const sequence = ++request;
    try {
      const sync = await api("GET", erpPath("/api/erp-sync", erp));
      if (!active() || sequence !== request) return;
      show(sync);
      // The issue can be about the copy in another ERP.
      const opened = next && openedEntry("erp_records");
      if (opened && ![...sync.links, ...sync.transfers, ...sync.waiting].some((row) => row.document === opened)) { clearTimeout(timer); return next(); }
      showOpened("erp_records", body, tr("This ERP record no longer needs a decision"));
    } catch (error) {
      if (!active() || sequence !== request) return;
      status.textContent = error.message;
      timer = setTimeout(refresh, 15000);
    }
  };
  queueMicrotask(refresh);
  return h("div", { class: "content", style: "max-width:900px" },
    h("p", { class: "muted" }, tr("BillCraft owns the reviewed invoice and the ERP owns its accounting record. BillCraft never changes a posted invoice or overwrites an edit without asking.")), picker, status, body);
}

// ---------- vendors that are the same in the ERP ----------
const ERP_VENDOR_FIELDS = { name: tr("Name"), postal_address: tr("Address"), vat_id: tr("VAT ID"), tax_id: tr("Tax ID"), contact_email: tr("Email"), website: tr("Website"), bank: tr("Bank details"), other_banks: tr("Other bank accounts") };
const ERP_VENDOR_TROUBLE = {
  shared: tr("Several BillCraft vendors are linked to this ERP vendor, so none of them is synced. Merge the vendors, or change a link."),
  missing: tr("This vendor no longer exists in the ERP. BillCraft deletes nothing. Link another ERP vendor or remove the link."),
  inactive: tr("This vendor is disabled in the ERP, so nothing is synced. BillCraft deletes nothing."),
};
const ERP_VENDOR_PROBLEMS = {
  not_allowed: tr("The BillCraft account in the ERP may not change vendors. Give it this right there. BillCraft tries again every hour."),
  refused: tr("The ERP did not save the change. Correct the value here, or enter it in the ERP."),
  failed: tr("The ERP gave no usable answer. BillCraft tries again by itself."),
};
const ERP_VENDOR_REASONS = { vat_id: tr("same VAT ID"), iban: tr("same IBAN") };
const isBankField = (field) => ["bank", "other_banks"].includes(field);
// Bank details arrive as “IBAN BIC”, and several accounts with a comma between them.
function erpVendorValue(field, value) {
  if (!value.trim()) return tr("empty");
  if (!isBankField(field)) return value;
  return value.split(", ").map((account) => {
    const [iban, bic] = account.split(" ");
    return [iban && printIban(iban), bic].filter(Boolean).join(" · ");
  }).join(", ");
}

// What happens with a detail that differs.
function erpVendorDetail(detail) {
  const { field: name, step } = detail;
  const [here, there] = [detail.billcraft, detail.erp].map((value) => erpVendorValue(name, value));
  const by_hand = { bank: tr("A person in the ERP has to confirm it there."), other_banks: tr("A person in the ERP has to confirm it there."),
    postal_address: tr("BillCraft cannot tell its parts apart, so enter it in the ERP or write it here as street, postal code and town.") };
  const text = detail.name_taken ? tr`BillCraft has ${here}, and the ERP has ${there}. Another vendor here already has that name. Merge the two, or rename one of them.` : {
    to_erp: () => detail.by_hand
      ? `${there} → ${here}. ${by_hand[name] || tr("It is too long for the ERP.")}`
      : tr`${there} → ${here} in the ERP`,
    from_erp: () => isBankField(name) ? tr`${here} → ${there}, after a confirmation` : tr`${here} → ${there} in BillCraft`,
    conflict: () => tr`BillCraft has ${here}, and the ERP has ${there}`,
  }[step]();
  return h("li", {}, `${ERP_VENDOR_FIELDS[name]}: ${text}`);
}

function erpVendors() {
  const org = currentOrg;
  const status = h("p", { class: "small", role: "status" }, "");
  const body = h("div", {}, h("p", { class: "muted" }, tr("Loading…")));
  const loose = h("div", {});
  let last, timer, request = 0;
  const active = () => org === currentOrg && body.isConnected;
  const later = (time) => { clearTimeout(timer); timer = setTimeout(refresh, time); };
  // Runs an action and shows the vendors as they are afterwards.
  const run = async (work, done) => {
    clearTimeout(timer);
    const sequence = ++request;
    try {
      const reply = await work();
      if (!active() || sequence !== request) return;
      status.textContent = typeof done === "function" ? done(reply) : done || "";
      if (reply?.vendors) show(reply); else await refresh();
      await reload("vendors", "docs");
    } catch (error) {
      if (!active() || sequence !== request) return;
      status.textContent = erpFailure(error);
      later(3000);
    }
  };
  const start = (list) => run(() => api("POST", "/api/erp-vendors/start", { revision: last.revision, vendors: list.map(({ vendor, version }) => ({ vendor, version })) }),
    (reply) => reply.changed ? trn(reply.changed, "{0} changed in the meantime. Check it again.", "{0} changed in the meantime. Check them again.", reply.changed) : tr("Started. The changes are on their way."));
  const decide = (row, detail, side) => run(() => api("POST", "/api/erp-vendors/decide",
    { revision: last.revision, vendor: row.vendor, field: detail.field, use: side, billcraft: detail.billcraft, erp: detail.erp }), tr("Saved"));
  const choose = (row, detail, side) => {
    if (!isBankField(detail.field)) return decide(row, detail, side);
    const [here, there] = [detail.billcraft, detail.erp].map((value) => erpVendorValue(detail.field, value));
    confirmBox(tr`Bank details of ${row.name}`, side === "erp"
      ? tr`Replace ${here} with ${there} in BillCraft? Check a new account with the supplier first, not with a number from the invoice or email.`
      : tr`Keep ${here}? A person in the ERP then has to confirm that it replaces ${there} there.`, side === "erp" ? tr("Replace bank details") : tr("Keep BillCraft's"), () => decide(row, detail, side));
  };
  const open = (detail) => detail.step === "conflict" || detail.name_taken || detail.step === "from_erp" && isBankField(detail.field);
  const title = (row) => h("div", {}, h("b", {}, row.name), " ", row.url && row.condition !== "missing" ? h("a", { href: row.url, target: "_blank", rel: "noreferrer" }, tr("Open in ERP")) : null,
    h("span", { class: "muted small" }, ` · ${[row.label !== row.name && row.label, row.record !== row.label && row.record].filter(Boolean).join(" · ") || tr("ERP vendor")}`));
  const edited = (row) => row.changed_at ? h("div", { class: "d" }, row.changed_by ? tr`Last changed in the ERP ${fmtTime(row.changed_at * 1000)} by ${row.changed_by}` : tr`Last changed in the ERP ${fmtTime(row.changed_at * 1000)}`) : null;
  const button = (label, onclick, about) => h("button", { class: "btn sm", "aria-label": about, onclick }, label);
  const line = (row, content, ...actions) => h("div", { class: "rowi", "data-entry": row.vendor }, h("div", { class: "t" }, title(row), content), actions);
  const details = (list) => h("ul", { class: "small", style: "margin:4px 0;padding-left:18px" }, list.map(erpVendorDetail));
  const section = (label, rows, note) => rows.length ? [h("h2", {}, `${label} (${rows.length})`), note ? h("p", { class: "muted small" }, note) : null, h("div", { class: "rows" }, rows)] : null;
  const decision = (row) => line(row, [
    row.details.filter(open).map((detail) => h("div", { class: "small", style: "margin-top:6px" },
      h("ul", { style: "margin:4px 0;padding-left:18px" }, erpVendorDetail(detail)),
      h("div", { class: "row" },
        detail.name_taken ? h("a", { class: "btn sm", href: "#/vendors" }, tr("Open vendors")) : button(tr("Use the ERP's"), () => choose(row, detail, "erp"), tr`Use the ERP's ${ERP_VENDOR_FIELDS[detail.field]} for ${row.name}`),
        button(tr("Keep BillCraft's"), () => choose(row, detail, "billcraft"), tr`Keep BillCraft's ${ERP_VENDOR_FIELDS[detail.field]} for ${row.name}`)))),
    edited(row)]);
  const show = (sync) => {
    if (JSON.stringify(sync) !== JSON.stringify(last)) draw(sync);
    later(sync.vendors.some((row) => ["reading", "waiting"].includes(row.condition)) ? 3000 : 15000);
  };
  const draw = (sync) => {
    last = sync;
    const notice = !sync.revision ? [h("p", { class: "notice" }, trParts`This organization has no ERP connection. ${adminLink("#/settings/erp", tr("Connect an ERP"))} to sync vendors.`)]
      : !sync.supported ? [h("p", { class: "notice" }, tr("The installed ERP plugin cannot sync vendors. Update it and the BillCraft module in the ERP."))]
      : !sync.enabled ? [h("p", { class: "notice" }, trParts`The vendor sync is off. Turn on “Sync vendors with the ERP” on the ${adminLink("#/settings/erp", tr("page of the ERP plugin"))}.`)] : null;
    if (notice) { body.replaceChildren(...notice); return; }
    const by = (...conditions) => sync.vendors.filter((row) => conditions.includes(row.condition));
    const fresh = by("start");
    const synced = by("synced").length, reading = by("reading").length;
    body.replaceChildren(...[
      sync.connected ? null : h("p", { class: "notice" }, trParts`The ERP connection is disabled, so nothing is synced. ${adminLink("#/settings/erp", tr("Open the ERP connection"))}`),
      h("p", { class: "muted small" }, [tr`${synced} the same on both sides`, reading ? tr`${reading} not read yet` : null, tr`${sync.unlinked} not linked`].filter(Boolean).join(" · ")),
      section(tr("Ready to start"), fresh.map((row) => line(row, row.details.length ? details(row.details) : h("div", { class: "d" }, tr("Both sides have the same details.")),
        button(tr("Start"), () => start([row]), tr`Start the sync of ${row.name}`))),
      tr("Nothing changes until you start. Then the changes below are made, and you choose where both sides differ.")),
      fresh.length > 1 ? h("div", { class: "row", style: "margin-top:8px" }, h("button", { class: "btn", onclick: () => start(fresh) }, tr`Start all ${fresh.length}`)) : null,
      section(tr("Needs a decision"), by("decide").map(decision)),
      section(tr("Broken links"), by("shared", "missing", "inactive").map((row) => line(row, h("div", { class: "d" }, ERP_VENDOR_TROUBLE[row.condition]),
        h("a", { class: "btn sm", href: "#/settings/erp-mappings" }, tr("Open mappings"))))),
      section(tr("Not finished"), by("waiting").map((row) => line(row, [details(row.details), row.problem ? h("div", { class: "d" }, ERP_VENDOR_PROBLEMS[row.problem]) : null]))),
      h("h2", {}, tr("Vendors without a link")),
      h("p", { class: "muted small" }, tr("BillCraft compares VAT IDs and IBANs and suggests matches. It never links by itself.")),
      h("div", { class: "row" }, h("button", { class: "btn", disabled: !sync.connected, onclick: find }, tr("Compare with the ERP"))),
      loose,
      sync.history.length ? [h("h2", {}, tr("Changes")), h("div", { class: "rows" }, sync.history.map((entry) => h("div", { class: "rowi" }, h("div", { class: "t" },
        h("div", {}, h("b", {}, S.vendors.find((vendor) => vendor.id === entry.vendor)?.name || tr("Removed vendor")), ` · ${ERP_VENDOR_FIELDS[entry.field]}`),
        h("div", { class: "d" }, `${erpVendorValue(entry.field, entry.before)} → ${erpVendorValue(entry.field, entry.after)}`),
        h("div", { class: "d" }, `${entry.source === "erp" ? entry.person ? tr`Changed in the ERP by ${entry.person}` : tr("Changed in the ERP") : entry.person ? tr`Changed in BillCraft by ${entry.person}` : tr("Changed in BillCraft")}, ${fmtTime(entry.at * 1000)}`)))))] : null,
    ].flat(Infinity).filter(Boolean));
  };
  const link = (vendor, record) => run(async () => {
    await api("PUT", "/api/erp-mappings", { revision: last.revision, subject: "vendor", id: vendor, target: record });
    loose.replaceChildren();
  }, tr("Linked. BillCraft reads the vendor, and then you can start its sync."));
  const create = (row) => confirmBox(tr`Create ${row.name} in BillCraft`, row.details.map(([name, value]) => `${ERP_VENDOR_FIELDS[name]}: ${erpVendorValue(name, value)}`).join(". "), tr("Create vendor"), () => run(async () => {
    const reply = await api("POST", "/api/erp-vendors/create", { revision: last.revision, record: row.id, version: row.version });
    loose.replaceChildren();
    return reply;
  }, tr`${row.name} was created and linked`));
  async function find() {
    loose.replaceChildren(h("p", { class: "muted small", role: "status" }, tr("Reading the vendors of the ERP…")));
    let found;
    try { found = await api("POST", "/api/erp-vendors/unlinked", { revision: last.revision }); }
    catch (error) { if (active()) loose.replaceChildren(h("p", { class: "notice", role: "alert" }, erpFailure(error))); return; }
    if (!active()) return;
    const about = (row) => h("div", { class: "d" }, row.details.filter(([name]) => name !== "name").map(([name, value]) => erpVendorValue(name, value)).join(" · ") || tr("No details"));
    const row = (entry, ...actions) => h("div", { class: "rowi", style: "flex-wrap:wrap" }, h("div", { class: "t", style: "min-width:160px" }, h("div", {}, h("b", {}, entry.name)), about(entry),
      entry.matches.map((match) => h("div", { class: "d" }, tr`Probably ${match.name}: ${ERP_VENDOR_REASONS[match.reason]}`))), actions);
    loose.replaceChildren(...[
      found.more ? h("p", { class: "notice" }, tr("The ERP has more vendors than BillCraft can compare here.")) : null,
      section(tr("Only in BillCraft"), found.billcraft.map((entry) => row(entry, entry.matches.map((match) => button(tr`Link to ${match.name}`, () => link(entry.id, match.id), tr`Link ${entry.name} to ${match.name}`)),
        entry.matches.length ? null : h("a", { class: "btn sm", href: "#/settings/erp-mappings" }, tr("Choose ERP vendor")))), tr("To create one of them in the ERP, open the BillCraft page there.")),
      section(tr("Only in the ERP"), found.erp.map((entry) => row(entry, entry.matches.map((match) => button(tr`Link to ${match.name}`, () => link(match.id, entry.id), tr`Link ${entry.name} to ${match.name}`)),
        button(tr("Create in BillCraft"), () => create(entry), tr`Create ${entry.name} in BillCraft`)))),
      found.billcraft.length + found.erp.length ? null : h("p", { class: "muted" }, tr("Every vendor is linked.")),
    ].flat(Infinity).filter(Boolean));
  }
  async function refresh() {
    clearTimeout(timer);
    if (!active()) return;
    const sequence = ++request;
    try {
      const sync = await api("GET", "/api/erp-vendors");
      if (!active() || sequence !== request) return;
      show(sync);
    } catch (error) {
      if (!active() || sequence !== request) return;
      status.textContent = error.message;
      later(15000);
    }
  }
  queueMicrotask(refresh);
  return h("div", { class: "content", style: "max-width:900px" },
    h("p", { class: "muted" }, tr("Keeps linked vendors the same on both sides. If only one side changed a detail, the other one follows. You decide if both changed it, and about every change of bank details from the ERP.")), status, lockedUnless(may("mappings:change"), body));
}

// ---------- bank data from the ERP ----------
const ERP_PAYMENT_STATUS = {
  unpaid: [tr("Unpaid"), "amber"], partial: [tr("Partly paid"), "amber"], paid: [tr("Paid"), "green"], overpaid: [tr("Overpaid"), "red"],
  credited: [tr("Settled by credit"), "green"], open: [tr("Refund open"), "amber"], partly_refunded: [tr("Partly refunded"), "amber"], refunded: [tr("Refunded"), "green"],
  assigned: [tr("Assigned to invoices"), "green"], unknown: [tr("Unknown"), ""],
};
const ERP_PAYMENT_DOUBT = {
  not_linked: tr("The invoice has no ERP record."),
  not_posted: tr("The invoice is not posted in the ERP."),
  credit_note: tr("The ERP did not report how much of this credit note is still open, so nothing is known about a refund. Older ERP plugins cannot report it. Check for an update of the plugin and of the BillCraft module in the ERP."),
  not_imported: tr("The bookings are still being read for the first time."),
  stale: tr("The bank data is not recent. Check the ERP connection, and the bank import in the ERP."),
  no_amounts: tr("The ERP did not report the invoice's total or open amount."),
  no_longer_reported: tr("The ERP stopped reporting a payment without saying why. Check the match in the ERP."),
  mismatch: tr("The amounts of the invoice, its payments and their bookings contradict each other. Check them in the ERP."),
  currency: tr("A payment has another currency, and the ERP did not report its amount in the invoice's currency."),
  unconfirmed: tr("The ERP has a payment that no booking confirms yet. Check it before you pay."),
  coverage: tr("No payment was found, but the bookings since the invoice date may be incomplete."),
};
// For a credit note, the money comes in.
const ERP_REFUND_DOUBT = {
  not_linked: tr("The credit note has no ERP record."),
  not_posted: tr("The credit note is not posted in the ERP."),
  no_amounts: tr("The ERP did not report the total of the credit note."),
  no_longer_reported: tr("The ERP stopped reporting a refund without saying why. Check the match in the ERP."),
  mismatch: tr("The amounts of the credit note, its refunds and their bookings contradict each other. Check them in the ERP."),
  currency: tr("A refund has another currency, and the ERP did not report its amount in the currency of the credit note."),
  unconfirmed: tr("The ERP has a refund that no booking confirms yet."),
  coverage: tr("No refund was found, but the bookings since the date of the credit note may be incomplete."),
};
const ERP_PAYMENT_STANDING = {
  confirmed: [tr("Confirmed"), "green"], reversed: [tr("Reversed"), ""], retracted: [tr("Undone in the ERP"), ""],
  missing: [tr("No longer reported"), "amber"], unverified: [tr("Booking not reported"), "amber"], mismatched: [tr("Contradicts its booking"), "red"],
};
const ERP_BOOKING_STATUS = {
  matched: [tr("Matched"), "green"], partial: [tr("Partly matched"), ""], unmatched: [tr("Not matched"), ""],
  reversed: [tr("Reversed"), ""], retracted: [tr("Removed in the ERP"), ""], no_longer_reported: [tr("No longer reported"), "amber"], mismatch: [tr("Contradictory amounts"), "red"],
};
const ERP_COVERAGE = { complete: tr("complete"), partial: tr("partly complete"), unknown: tr("completeness unknown") };
// The exact decimal text, because a number could lose digits.
const erpMoney = (value) => `${value.amount} ${value.currency}`;

// Evidence from the bank only. The invoice date, due date and payment details are shown elsewhere.
function erpPaymentContent(view) {
  const [label, color] = ERP_PAYMENT_STATUS[view.status];
  if (view.kind === "credit_note") return [
    h("div", { class: "row" }, h("span", { class: `badge ${color}` }, label),
      view.paid ? h("span", {}, tr`${erpMoney(view.paid)} of ${erpMoney(view.total)} refunded according to the bank`) : null,
      view.observed_at ? h("span", { class: "muted" }, tr`Bank data from ${new Date(view.observed_at * 1000).toLocaleString(locale)}`) : null),
    view.doubt ? h("div", {}, ERP_REFUND_DOUBT[view.doubt] || ERP_PAYMENT_DOUBT[view.doubt]) : null,
    view.credited && Number(view.credited.amount) ? h("div", {}, tr`Assigned to invoices: ${erpMoney(view.credited)}`) : null,
    ["open", "partly_refunded"].includes(view.status) && view.remaining ? h("div", {}, tr`Still to come: ${erpMoney(view.remaining)}`) : null,
    view.pending ? h("div", {}, tr`The ERP counts ${erpMoney(view.pending)} as settled, but no booking confirms a refund.`) : null,
    view.status !== "unknown" && !view.credited ? h("div", {}, tr`The ERP did not report the open amount.${view.status === "partly_refunded" ? tr(" The rest can be assigned to an invoice, or still to come.") : ""}`) : null,
    view.status === "open" ? h("div", { class: "muted" }, tr`No refund up to ${fmtDate(view.covered_through)}.`) : null,
    erpPaymentRows(view.payments),
  ];
  return [
    h("div", { class: "row" }, h("span", { class: `badge ${color}` }, label),
      view.paid ? h("span", {}, tr`${erpMoney(view.paid)} of ${erpMoney(view.total)} confirmed by the bank`) : null,
      view.observed_at ? h("span", { class: "muted" }, tr`Bank data from ${new Date(view.observed_at * 1000).toLocaleString(locale)}`) : null),
    view.doubt ? h("div", {}, ERP_PAYMENT_DOUBT[view.doubt]) : null,
    view.credited && Number(view.credited.amount) ? h("div", {}, tr`Credited: ${erpMoney(view.credited)}`) : null,
    view.pending ? h("div", {}, tr`The ERP counts ${erpMoney(view.pending)} as settled, but no booking confirms a payment. It can be on its way, or a discount.`) : null,
    view.status !== "unknown" && !view.credited ? h("div", {}, tr`The ERP did not report the open amount. ${view.status === "partial" ? tr("The rest can be a discount or credit, or still open.") : tr("A credit note could be missing here.")}`) : null,
    view.status === "unpaid" ? h("div", { class: "muted" }, tr`No payment up to ${fmtDate(view.covered_through)}.`) : null,
    erpPaymentRows(view.payments),
  ];
}

const erpPaymentRows = (rows) => rows.map((row) => h("div", { class: "row" },
  h("span", { class: `badge ${ERP_PAYMENT_STANDING[row.standing][1]}` }, ERP_PAYMENT_STANDING[row.standing][0]),
  h("span", {}, tr`Booked ${fmtDate(row.booking_date)}${row.value_date ? tr`, value date ${fmtDate(row.value_date)}` : ""} · ${erpMoney(row.bank_amount)}${row.invoice_amount && row.invoice_amount.currency !== row.bank_amount.currency ? ` (${erpMoney(row.invoice_amount)})` : ""} · ${row.account}`),
  row.url ? h("a", { href: row.url, target: "_blank", rel: "noreferrer" }, tr("Open in ERP")) : null));

function erpPaymentLine(id) {
  const org = currentOrg;
  const panel = h("div", { class: "erp-payment small", hidden: true, role: "status" });
  queueMicrotask(async () => {
    const view = await api("GET", `/api/erp-payments/${encodeURIComponent(id)}`).catch(() => null);
    if (!view || org !== currentOrg || !panel.isConnected) return;
    panel.hidden = false;
    panel.replaceChildren(field(view.kind === "credit_note" ? tr("Refund according to the bank") : tr("Payment according to the bank"), h("div", {}, erpPaymentContent(view))));
  });
  return panel;
}

// The invoices of a credit note, or the credit notes of an invoice. The document names one, and the ERP assigns them.
function creditLinksContent(view) {
  const credit = view.kind === "credit_note";
  const open = (item) => item.status === "accepted" ? h("button", { "data-reads": true, class: "btn sm", onclick: () => {
    S.ui.selected = item.document; S.ui.scope = null;
    goToInvoices({ search: item.number || "", period: "all", vendor: "", integration: "", tagFilter: [], tagMode: "all", missing: "" });
  } }, credit ? tr("Open invoice") : tr("Open credit note"))
    : item.status === "pending" ? h("a", { class: "btn sm", href: `#/open/${encodeURIComponent(currentOrg)}/inbox/${encodeURIComponent(item.document)}` }, tr("Open in Inbox"))
    : h("span", { class: "muted" }, item.document ? tr("Ignored in BillCraft") : tr("Not linked to a document in BillCraft"));
  return [
    credit && view.named && !view.items.some((item) => item.named) ? h("div", {}, view.matches ? tr`The document names the invoice ${view.named}. ${view.matches} invoices of this vendor have this number, so none is linked.` : tr`The document names the invoice ${view.named}. BillCraft has no invoice of this vendor with this number.`) : null,
    view.items.map((item) => h("div", { class: "row" },
      item.named ? h("span", { class: "badge" }, credit ? tr("Named in the document") : tr("Named in the credit note")) : null,
      item.assigned ? h("span", { class: "badge green" }, tr("Assigned in the ERP")) : null,
      h("b", {}, item.number || tr("No number")),
      item.assigned ? h("span", {}, erpMoney(item.assigned)) : null,
      open(item),
      item.url ? h("a", { href: item.url, target: "_blank", rel: "noreferrer" }, tr("Open in ERP")) : null)),
  ];
}

async function answerReminder(id, answer, done) {
  await api("POST", `/api/payment-reminders/${encodeURIComponent(id)}`, answer);
  toast(done);
}
/** The invoices of a payment reminder, chosen by a person. */
function chooseReminderInvoices(reminder, saved) {
  const chosen = new Map(reminder.invoices.map((entry) => [entry.id, entry]));
  const list = h("div", { class: "rows", style: "max-height:45vh;overflow:auto" });
  const row = (entry) => h("label", { class: "rowi" }, h("input", { type: "checkbox", checked: chosen.has(entry.id), onchange: (e) => { if (e.target.checked) chosen.set(entry.id, entry); else chosen.delete(entry.id); } }),
    h("div", { class: "t" }, h("div", {}, h("b", {}, entry.vendor || tr("Unknown Vendor")), ` ${entry.number}`), h("div", { class: "small muted" }, [fmtDate(entry.date), money(entry)].filter(Boolean).join(" · "))));
  let request = 0;
  const load = async () => {
    const now = ++request;
    try {
      const found = await api("GET", `/api/payment-reminders/${encodeURIComponent(reminder.id)}/choices?search=${encodeURIComponent(search.value.trim())}`);
      if (now !== request) return;
      // What is ticked stays visible, also if the search does not find it.
      const hidden = [...chosen.values()].filter((entry) => !found.some((other) => other.id === entry.id));
      const rows = [...hidden, ...found];
      list.replaceChildren(...(rows.length ? rows.map(row) : [h("p", { class: "muted" }, tr("No invoice matches"))]));
    } catch (error) { if (now === request) list.replaceChildren(h("p", { class: "notice", role: "alert" }, error.message)); }
  };
  const search = inp("", { type: "search", placeholder: tr("Vendor or invoice number"), "aria-label": tr("Search invoices"), style: "width:100%;margin:12px 0", oninput: load });
  modal(tr("Invoices of this reminder"), [
    h("p", {}, tr("Tick the invoices that the reminder is about. Without a tick, BillCraft looks for them by their numbers.")), search, list,
  ], [{ label: tr("Save"), class: "primary", onclick: async () => {
    await answerReminder(reminder.id, { invoices: [...chosen.keys()] }, tr("Invoices saved"));
    await saved();
  } }]);
  load();
}
/** The reminders about an invoice. */
function remindersLine(id) {
  const org = currentOrg;
  const panel = h("div", { class: "reminders", hidden: true, role: "status" });
  const load = async () => {
    const view = await api("GET", `/api/documents/${encodeURIComponent(id)}/payment-reminders`).catch(() => null);
    if (!view || org !== currentOrg || !panel.isConnected) return;
    const entry = (r) => h("div", { class: "small" }, h("b", {}, r.certainty === "question" ? tr`Maybe a payment reminder of ${fmtDate(r.date)}` : tr`Payment reminder of ${fmtDate(r.date)}`),
      reminderFacts(r) ? ` · ${reminderFacts(r)}` : null, h("div", { class: "muted" }, [r.from, r.subject].filter(Boolean).join(" · ")),
      h("div", { class: "row" }, r.document ? h("a", { class: "btn sm", href: `/api/documents/${encodeURIComponent(r.document)}/pdf`, target: "_blank", rel: "noreferrer" }, tr("Open PDF")) : null,
        only("editor", h("button", { type: "button", class: "btn sm", onclick: () => chooseReminderInvoices(r, load) }, tr("Change invoices…")))));
    const own = view.own && view.own.certainty === "certain" ? h("div", { class: "small" },
      view.own.invoices.length ? tr`About ${listText(view.own.invoices.map((named) => named.number))}` : tr("It is not clear which invoice it is about."),
      view.own.missing.length ? ` ${tr`BillCraft does not have ${listText(view.own.missing)}.`}` : null,
      only("editor", h("div", { class: "row" }, h("button", { type: "button", class: "btn sm", onclick: () => chooseReminderInvoices(view.own, load) }, tr("Change invoices…"))))) : null;
    panel.hidden = !own && !view.about.length;
    panel.replaceChildren(...[own && field(tr("Invoices of this reminder"), own), view.about.length ? field(tr("Payment reminders"), h("div", {}, view.about.map(entry))) : null].filter(Boolean));
  };
  queueMicrotask(load);
  return panel;
}

function creditLinksLine(id) {
  const org = currentOrg;
  const panel = h("div", { class: "small", hidden: true, role: "status" });
  queueMicrotask(async () => {
    const view = await api("GET", `/api/credit-links/${encodeURIComponent(id)}`).catch(() => null);
    if (!view || !(view.named || view.items.length) || org !== currentOrg || !panel.isConnected) return;
    panel.hidden = false;
    panel.replaceChildren(field(view.kind === "credit_note" ? tr("Credited invoices") : tr("Credit notes"), h("div", {}, creditLinksContent(view))));
  });
  return panel;
}

function erpBank() {
  const org = currentOrg;
  const status = h("p", { class: "small", role: "status" }, "");
  const body = h("div", {}, h("p", { class: "muted" }, tr("Loading…")));
  const list = h("div", {});
  const thisMonth = () => { const now = new Date(); return `${now.getFullYear()}-${String(now.getMonth() + 1).padStart(2, "0")}`; };
  // Some browsers show a text field for a month, so the value can be anything.
  const month = h("input", { type: "month", value: thisMonth(), placeholder: tr("YYYY-MM"), "aria-label": tr("Booking month"), onchange: () => {
    month.value = chosen = month.value.trim() || thisMonth();
    return loadEntries();
  } });
  // A refresh uses the last choice, because the field can be half typed.
  let chosen = month.value, listed;
  let last, shown, timer, request = 0;
  const active = () => org === currentOrg && body.isConnected;
  const failed = (error) => { if (org === currentOrg) status.textContent = erpFailure(error); };
  const change = async (method, path, input, done) => {
    try {
      const overview = await api(method, "/api/erp-bank" + path, { revision: last.revision, ...input });
      if (!active()) return;
      status.textContent = done || "";
      show(overview);
      await loadEntries();
    } catch (error) { throw new Error(erpFailure(error)); }
  };
  const act = (...args) => () => change(...args).catch(failed);
  const entryRow = (entry) => {
    const [label, color] = ERP_BOOKING_STATUS[entry.matching];
    const account = last.accounts.find((known) => known.id === entry.account);
    return h("div", { class: "rowi" }, h("div", { class: "t" },
      h("div", {}, h("b", {}, entry.counterparty || (entry.incoming ? tr("Unknown payer") : tr("Unknown recipient"))), ` ${erpMoney(entry.amount)}`),
      h("div", { class: "d" }, tr`Booked ${fmtDate(entry.booking_date)}${entry.value_date ? tr`, value date ${fmtDate(entry.value_date)}` : ""} · ${account?.label || entry.account}${entry.incoming ? tr(" · Incoming") : ""}`),
      entry.description ? h("div", { class: "d" }, entry.description) : null,
      entry.matching === "partial" && entry.allocated ? h("div", { class: "d" }, tr`${erpMoney(entry.allocated)} is matched`) : null,
      entry.invoices.map((invoice) => h("div", { class: "d" }, invoice.document ? `${ERP_KINDS[invoice.kind]}: ${invoice.vendor || tr("Unknown Vendor")} ${invoice.invoice_number || ""}` : invoice.kind === "credit_note" ? tr`ERP credit note ${invoice.record}, which is not in BillCraft` : tr`ERP invoice ${invoice.record}, which is not in BillCraft`))),
      entry.url ? h("a", { href: entry.url, target: "_blank", rel: "noreferrer" }, tr("Open in ERP")) : null,
      h("span", { class: `badge ${color}` }, label));
  };
  const loadEntries = async () => {
    const sequence = ++request, wanted = chosen;
    // The rows of another month must not stay below the field.
    if (listed !== wanted) { listed = null; list.replaceChildren(); }
    if (!/^\d{4}-(0[1-9]|1[0-2])$/.test(wanted)) {
      list.replaceChildren(h("p", { class: "small", role: "alert" }, tr`Enter the month as YYYY-MM, for example ${thisMonth()}.`));
      return;
    }
    try {
      const entries = await api("GET", `/api/erp-bank/entries?month=${wanted}-01`);
      if (!active() || sequence !== request) return;
      listed = wanted;
      list.replaceChildren(entries.length ? h("div", { class: "rows" }, entries.map(entryRow))
        : h("p", { class: "muted" }, tr("No bookings in this month.")));
    } catch (error) {
      if (!active() || sequence !== request) return;
      if (listed) failed(error);
      else list.replaceChildren(h("p", { class: "small", role: "alert" }, erpFailure(error)));
    }
  };
  const addAccount = () => {
    const text = inp("", { "aria-label": tr("Search bank accounts"), placeholder: tr("Leave empty to list all") });
    const start = h("input", { type: "date", "aria-label": tr("Read bookings from") });
    const results = h("div", { class: "rows" }), note = h("p", { class: "small", role: "status" }, "");
    let close;
    const search = async () => {
      note.textContent = tr("Searching…");
      try {
        const found = await api("POST", "/api/erp-bank/accounts/search", { revision: last.revision, text: text.value });
        note.textContent = found.items.length ? found.more ? tr("There are more accounts. Enter a longer search text.") : "" : tr("No bank account found.");
        const used = text.value;
        results.replaceChildren(...found.items.map((item) => h("div", { class: "rowi" }, h("div", { class: "t" }, erpRecord(item)), h("button", { class: "btn sm", onclick: async () => {
          if (!start.value) { note.textContent = tr("Choose the first booking date to read."); return; }
          try { await change("PUT", "/accounts", { account: item.id, text: used, start: start.value }, tr("Reading the bookings…")); close(); }
          catch (error) { note.textContent = error.message; }
        } }, tr("Add")))));
      } catch (error) { note.textContent = erpFailure(error); }
    };
    close = modal(tr("Add bank account"), [field(tr("Read bookings from"), start, tr("Choose a date before your oldest unpaid invoice.")), field(tr("Search ERP bank accounts"), h("div", { class: "row", style: "flex-wrap:nowrap" }, text, h("button", { class: "btn", onclick: search }, tr("Search")))), note, results], []);
    search();
  };
  const confirmPeriod = (account) => {
    const from = h("input", { type: "date", value: account.start, "aria-label": tr("Complete from") }), through = h("input", { type: "date", "aria-label": tr("Complete through") });
    const note = inp("", { "aria-label": tr("How you checked it"), placeholder: tr("For example: compared with statement 11/2026") });
    modal(tr`Confirm bookings of ${account.label}`, [h("p", {}, tr("Confirm only if the ERP has every booking of this period. BillCraft then shows invoices without a payment as unpaid. This never marks an invoice as paid.")), field(tr("Complete from"), from), field(tr("Complete through"), through), field(tr("How you checked it"), note)], [
      { label: tr("Confirm"), class: "primary", onclick: () => change("POST", "/confirmations", { account: account.id, from: from.value, through: through.value, note: note.value }, tr("Confirmed. BillCraft reads the bookings again.")) }]);
  };
  const accountRow = (account) => h("div", { class: "rowi rowi-stacked" },
    h("div", { class: "row" }, h("b", {}, account.label), account.detail ? h("span", { class: "muted" }, account.detail) : null, h("span", { class: "spacer" }),
      account.stale ? h("span", { class: "badge red" }, tr("Not up to date")) : account.pending ? h("span", { class: "badge amber" }, tr`${account.pending} months left to read`) : h("span", { class: "badge green" }, tr("Up to date")),
      h("button", { class: "btn sm", onclick: () => confirmPeriod(account) }, tr("Confirm period")),
      h("button", { class: "btn sm", onclick: () => confirmBox(tr("Remove bank account"), tr`Remove ${account.label} and its bookings and confirmations from BillCraft? Nothing changes in the ERP.`, tr("Remove"), () => change("PUT", "/accounts", { account: account.id, start: null }, tr("Removed"))) }, tr("Remove"))),
    h("div", { class: "small muted" }, tr`From ${fmtDate(account.start)} · ${account.refreshed_at ? tr`All months read since ${new Date(account.refreshed_at * 1000).toLocaleString(locale)}` : tr("Not read yet")}${account.stale && account.observed_at ? tr` · Bank data from ${new Date(account.observed_at * 1000).toLocaleString(locale)}` : ""} · ${account.covered_through ? tr`Complete through ${fmtDate(account.covered_through)}` : tr("Completeness not proven")}`),
    account.problem ? h("div", { class: "small" }, tr`The last attempt failed: ${serverText(account.problem)}`) : null,
    account.confirmations.map((entry) => h("div", { class: "row small" }, h("span", {}, tr`Confirmed by a person on ${new Date(entry.confirmed_at).toLocaleDateString(locale)}: ${fmtDate(entry.period.from)} – ${fmtDate(entry.period.through)} · ${entry.note}`),
      h("button", { class: "btn sm", onclick: act("DELETE", "/confirmations", { confirmation: entry.id }, tr("Confirmation withdrawn")) }, tr("Withdraw")))),
    h("details", { class: "small" }, h("summary", {}, tr("What the ERP reports for each month")), h("ul", {}, account.months.map((entry) => h("li", {},
      `${entry.month.slice(0, 7)}: ${entry.coverage ? ERP_COVERAGE[entry.coverage.state] : tr("not read yet")}${entry.coverage?.intervals.length ? ` (${entry.coverage.intervals.map((part) => `${fmtDate(part.from)} – ${fmtDate(part.through)}`).join(", ")})` : ""}${entry.coverage?.source ? ` · ${entry.coverage.source}` : ""}${entry.refreshed_at ? tr` · read ${new Date(entry.refreshed_at * 1000).toLocaleString(locale)}` : ""}`)))));
  const show = (overview) => {
    last = overview;
    const state = JSON.stringify(overview);
    if (state === shown) return;
    shown = state;
    if (!overview.revision) {
      body.replaceChildren(h("p", { class: "notice" }, trParts`This organization has no ERP connection. ${h("a", { href: "#/settings/erp" }, tr("Connect an ERP"))} to read bookings.`));
      return;
    }
    body.replaceChildren(...[
      overview.enabled ? null : h("p", { class: "notice" }, trParts`The ERP connection is disabled, so no bookings are read. ${h("a", { href: "#/settings/erp" }, tr("Open the ERP connection"))}`),
      overview.supported ? null : h("p", { class: "notice" }, tr("The installed ERP adapter cannot read bookings.")),
      h("div", { class: "row" }, h("h2", {}, tr("Bank accounts")), h("span", { class: "spacer" }),
        overview.enabled && overview.supported ? [
          overview.accounts.length ? h("button", { class: "btn", onclick: act("POST", "/refresh", {}, tr("Reading the bookings…")) }, tr("Check now")) : null,
          h("button", { class: "btn primary", onclick: addAccount }, tr("Add bank account"))] : null),
      overview.accounts.length ? h("div", { class: "rows" }, overview.accounts.map(accountRow)) : h("p", { class: "muted" }, tr("No bank account selected.")),
      overview.accounts.length ? [h("div", { class: "row" }, h("h2", {}, tr("Bookings")), h("span", { class: "spacer" }), h("label", {}, trParts`Month ${month}`)),
        h("p", { class: "muted small" }, tr("What BillCraft read from the ERP. Match bookings, and handle those without an invoice, in the ERP.")), list] : null,
    ].flat(Infinity).filter(Boolean));
  };
  const refresh = async () => {
    clearTimeout(timer);
    if (!active()) return;
    try {
      const overview = await api("GET", "/api/erp-bank");
      if (!active()) return;
      const changed = JSON.stringify(overview) !== shown;
      show(overview);
      if (changed && overview.accounts.length) await loadEntries();
    } catch (error) { failed(error); }
    timer = setTimeout(refresh, last?.accounts.some((account) => account.pending) ? 3000 : 15000);
  };
  queueMicrotask(refresh);
  return h("div", { class: "content", style: "max-width:900px" },
    h("p", { class: "muted" }, tr("The ERP matches payments, and BillCraft only reads the result. An invoice counts as paid only if a booked bank transaction confirms it.")), status, body);
}

const ERP_TRANSFER_PHASES = {
  draft: [tr("Preparing ERP draft"), "amber"],
  original: [tr("Sending original PDF"), "amber"],
  review_draft: [tr("Needs review"), "amber"],
  review_original: [tr("Original PDF needs attention"), "amber"],
  complete: [tr("Draft and original sent"), "green"],
  finished_without_original: [tr("Original PDF step closed"), ""],
  stopped: [tr("Transfer stopped"), ""],
};
const ERP_UPDATE_PHASES = { draft: [tr("Updating ERP draft"), "amber"], complete: [tr("Changes sent"), "green"], stopped: [tr("Update stopped"), ""] };

function erpTransferContent(transfer, act) {
  const [label, color] = transfer.paused ? [tr("ERP connection paused"), "amber"] : transfer.update && ERP_UPDATE_PHASES[transfer.phase] || ERP_TRANSFER_PHASES[transfer.phase];
  const retry = transfer.retry_at ? new Date(transfer.retry_at * 1000).toLocaleString(locale) : null;
  return [
    transfer.other_erp != null ? h("div", { class: "muted" }, tr`This transfer belongs to ${transfer.other_erp || tr("an earlier ERP connection")}, not to the ERP that is in use now.`) : null,
    h("div", { class: "row" }, h("span", { class: `badge ${color}` }, label),
      transfer.url ? h("a", { href: transfer.url, target: "_blank", rel: "noreferrer" }, tr("Open in ERP"))
        : transfer.record ? h("span", { class: "muted" }, tr`ERP record ${transfer.record}`) : null),
    transfer.error ? h("div", { class: "muted" }, serverText(transfer.error)) : null,
    transfer.paused ? only("admin", h("a", { href: "#/settings/erp" }, tr("ERP connection settings")))
      : retry ? h("div", { class: "muted" }, tr`Next retry ${retry}`) : null,
    transfer.can_retry ? h("button", { class: "btn sm", onclick: () => act(transfer, "retry") }, tr("Retry")) : null,
    transfer.can_confirm_absent ? h("button", { class: "btn sm", onclick: () => confirmBox(
      tr("Confirm no ERP draft"),
      tr("Confirm that you checked the ERP and the previous request has settled without creating a draft. BillCraft will check the original key again before a new preview can send the invoice."),
      tr("Confirm no draft"), () => act(transfer, "confirm_absent")) }, tr("Resolve draft status")) : null,
    transfer.can_cancel ? h("button", { class: "btn sm", onclick: () => confirmBox(
      tr("Cancel ERP transfer"), tr("Cancel this transfer before BillCraft sends the draft?"),
      tr("Cancel transfer"), () => act(transfer, "cancel")) }, tr("Cancel transfer")) : null,
    transfer.can_close_original ? h("button", { class: "btn sm", onclick: () => confirmBox(
      tr("Close original PDF step"),
      tr("Confirm that you checked the ERP record and any earlier PDF upload has settled. Closing this step keeps the ERP record in the transfer history."),
      tr("Close PDF step"), () => act(transfer, "close_original")) }, tr("Close PDF step")) : null,
  ];
}

function erpTransferLine(id, erp = null) {
  const org = currentOrg;
  const path = erpPath(`/api/erp-transfers/${encodeURIComponent(id)}`, erp);
  const panel = h("div", { class: "erp-transfer small", hidden: true, role: "status" });
  let timer;
  let request = 0;
  let last;
  let working = false;
  const show = (transfer) => {
    panel.hidden = !transfer;
    const state = JSON.stringify(transfer);
    if (state !== last) {
      last = state;
      panel.replaceChildren(...(transfer ? [field(erpLabel(tr("ERP transfer"), erp), h("div", {}, erpTransferContent(transfer, act)))] : []));
    }
    if (working && !transfer?.working) document.querySelectorAll(".erp-link").forEach((other) => other.dispatchEvent(new Event("erp-link-changed")));
    working = transfer?.working;
    if (transfer?.working || transfer?.paused) timer = setTimeout(refresh, 3000);
  };
  const active = () => org === currentOrg && panel.isConnected;
  const act = async (transfer, action) => {
    if (!active()) return;
    clearTimeout(timer);
    const sequence = ++request;
    try {
      const current = await api("POST", path, { transfer: transfer.id, action });
      if (active() && sequence === request) show(current);
    } catch (error) {
      fail(error);
      if (active() && sequence === request) await refresh();
    }
  };
  const refresh = async () => {
    clearTimeout(timer);
    if (!active()) return;
    const sequence = ++request;
    try {
      const transfer = await api("GET", path);
      if (active() && sequence === request) show(transfer);
    } catch {
      if (active() && last && sequence === request) timer = setTimeout(refresh, 5000);
    }
  };
  panel.addEventListener("erp-transfer-queued", refresh);
  queueMicrotask(refresh);
  return panel;
}

const NOTIFICATION_STATUS = {
  waiting: [tr("Waits for the next attempt"), "warn"], sending: [tr("Sending"), ""], sent: [tr("Sent"), "on"],
  uncertain: [tr("May not have arrived"), "warn"], obsolete: [tr("No longer needed"), ""],
};

function notificationSettings() {
  const org = currentOrg;
  const body = h("div", { class: "content", style: "max-width:820px" }, h("p", { class: "muted" }, tr("Loading…")));
  body.headActions = h("div");
  const load = async () => {
    try {
      const data = await api("GET", "/api/notifications");
      if (org === currentOrg && body.isConnected) body.replaceChildren(...notificationForm(data, load, body));
    } catch (error) { body.replaceChildren(h("p", { class: "notice", role: "alert" }, error.message)); }
  };
  queueMicrotask(load);
  return body;
}

function notificationForm(data, redraw, body) {
  const { settings, history } = data;
  const org = currentOrg;
  const channel = sel(settings.channel, [["email", tr("Email")], ["service", tr("Chat or push service")], ["webhook", tr("Webhook")]], { "aria-label": tr("Channel") });
  const recipient = inp(settings.recipient, { type: "email", placeholder: "you@example.com", "aria-label": tr("Email address") });
  const url = inp("", { placeholder: settings.url ? tr("Saved") : "https://example.com/hook", autocomplete: "off", "aria-label": tr("Webhook address") });
  const service = inp("", { placeholder: settings.service ? tr("Saved") : "ntfy://my-topic", autocomplete: "off", "aria-label": tr("Service address") });
  const hour = inp(String(settings.hour), { type: "number", min: 0, max: 23, "aria-label": tr("Hour") });
  const days = inp(String(settings.before_due ?? 3), { type: "number", min: 0, max: 60, "aria-label": tr("Days before the due date") });
  const toggle = (label, hint, on) => checkbox(label, on, hint, true);
  const kinds = {
    before: toggle(tr("Unpaid invoices before they are due"), null, settings.before_due != null),
    overdue: toggle(tr("Overdue invoices"), null, settings.overdue),
    monthly_export: toggle(tr("Monthly exports"), tr("A month is incomplete, failed, or changed after its export."), settings.monthly_export),
    collection: toggle(tr("Collecting invoices"), tr("An integration failed, or its sign-in expired."), settings.collection),
    missing_invoices: toggle(tr("Missing invoices"), tr("A regular invoice of a vendor did not arrive."), settings.missing_invoices),
    payment_reminders: toggle(tr("Payment reminders"), tr("A vendor sent a payment reminder by email."), settings.payment_reminders),
    backup: toggle(tr("Backups"), tr("The scheduled backup of the whole installation failed or is overdue."), settings.backup),
    other: toggle(tr("Missing data and other failures"), tr("Missing tags, PDFs and due dates, failed exports, ERP records, ERP keys that expire and old bank data."), settings.other),
  };
  // A new setup starts with the language of the person. An existing one stays as it was.
  const fresh = !history.length && !Object.values(kinds).some((kind) => kind.input.checked);
  const messageLanguage = sel(settings.language || (fresh ? language : "en"), Object.entries(LANGUAGES), { "aria-label": tr("Language of the messages") });
  const details = toggle(tr("Name the invoices"), tr("Adds the name of the organization, vendors, invoice numbers, amounts and account names. Without this, a message only has numbers."), settings.details);
  const email = rowItem(tr("Email address"), null, recipient), noServer = h("div", {}, mailServerNotice());
  const inLanguage = rowItem(tr("Language of the messages"), null, messageLanguage);
  const hook = rowItem(tr("Webhook address"), tr("Receives JSON by POST. The address can contain a secret, so BillCraft never shows it again."), url);
  const chat = rowItem(tr("Service address"), [tr`The address contains a token, so BillCraft never shows it again. Supported: ${data.services.join(", ")}. `,
    h("a", { href: "https://github.com/EckPhi/billcraft/blob/main/docs/tagging.md#chat-and-push-services", target: "_blank", rel: "noopener" }, tr("How to write an address"))], service);
  const draw = () => { email.hidden = channel.value !== "email"; chat.hidden = channel.value !== "service"; hook.hidden = channel.value !== "webhook"; inLanguage.hidden = channel.value === "webhook"; noServer.hidden = channel.value !== "email"; };
  channel.addEventListener("change", draw);
  draw();
  // An address of a channel that is not chosen stays as it was, because no test covers it.
  const address = (kind, input) => (channel.value === kind && input.value) || settings[kind === "webhook" ? "url" : kind] || "";
  const values = () => ({
    channel: channel.value, recipient: recipient.value, url: address("webhook", url), service: address("service", service), hour: Number(hour.value),
    before_due: kinds.before.input.checked ? Number(days.value) : null, overdue: kinds.overdue.input.checked,
    monthly_export: kinds.monthly_export.input.checked, collection: kinds.collection.input.checked, missing_invoices: kinds.missing_invoices.input.checked, payment_reminders: kinds.payment_reminders.input.checked, backup: kinds.backup.input.checked, other: kinds.other.input.checked, details: details.input.checked,
    language: messageLanguage.value,
  });
  const run = (work, done) => async (event) => {
    const button = event.currentTarget;
    button.disabled = true;
    try { await work(); toast(done); await redraw(); } catch (error) { fail(error); } finally { button.disabled = false; }
  };
  const save = async () => {
    if (org !== currentOrg) throw new Error(tr("The organization changed, so nothing was saved."));
    await api("PUT", "/api/notifications", values());
    toast(tr("Saved"));
    await redraw();
  };
  const test = async () => {
    if (org !== currentOrg) throw new Error(tr("The organization changed, so no test was sent."));
    await api("POST", "/api/notifications/test", values());
    return tr("The test was sent.");
  };
  const edited = tracked(values);
  const bar = saveBar(body, {
    save, test, testLabel: tr("Send a test"), kept: keptTest("notifications", settings), tested: () => [channel.value, recipient.value], changed: () => settings.paused || edited(),
    hint: settings.paused ? tr("Save to turn notifications on again") : tr("Unsaved changes"),
    connection: () => {
      // A saved address was not in use while another channel was chosen.
      const switched = channel.value !== settings.channel;
      const [entered, saved] = { email: [recipient.value.trim() !== settings.recipient && recipient.value.trim(), recipient.value.trim()],
        service: [service.value, settings.service], webhook: [url.value, settings.url] }[channel.value];
      const address = entered || switched && saved;
      return address ? [channel.value, address] : null;
    },
  });
  body.headActions.replaceChildren(bar);
  return [
    h("p", { class: "muted" }, trParts`BillCraft sends one message a day at most, and only if there is something new under ${h("a", { href: "#/attention" }, tr("Open Issues"))}. It tells you about an issue once, and again if it changes. Reminders about payments wait while the bank data is not recent.`),
    settings.paused ? h("p", { class: "notice" }, tr("Notifications are paused, because this installation was restored from a backup. Save these settings to turn them on again.")) : null,
    h("div", { class: "section-title" }, tr("Tell me about")),
    h("div", { class: "card", style: "display:grid;gap:12px" }, kinds.before, field(tr("Days before the due date"), days), kinds.overdue, kinds.monthly_export, kinds.collection, kinds.missing_invoices, kinds.payment_reminders, kinds.backup, kinds.other),
    h("div", { class: "section-title" }, tr("How")),
    noServer,
    h("div", { class: "rows" }, rowItem(tr("Channel"), null, channel), email, chat, hook, inLanguage, rowItem(tr("Not before"), tr("Hour of the day, from 0 to 23."), hour)),
    bar.testRow,
    h("div", { class: "card", style: "margin-top:12px" }, details),
    history.length ? h("div", { class: "section-title" }, tr("Last notifications")) : null,
    history.length ? h("div", { class: "rows" }, history.map((entry) => {
      const [label, color] = NOTIFICATION_STATUS[entry.status];
      return h("div", { class: "rowi" }, h("div", { class: "t" },
        h("div", {}, fmtDate(entry.day), " ", h("span", { class: `pill ${color}` }, label)),
        entry.error && entry.status !== "sent" ? h("div", { class: "small" }, serverText(entry.error)) : null,
        h("div", { class: "d" }, trn(entry.attempts, "{0} attempt, last {1}", "{0} attempts, last {1}", entry.attempts, fmtTime(entry.updated_at)))),
      ["waiting", "uncertain"].includes(entry.status) ? h("button", { class: "btn sm", onclick: run(() => api("POST", "/api/notifications/again", { id: entry.id }), tr("Tried again")) }, entry.status === "uncertain" ? tr("Send again") : tr("Try now")) : null);
    })) : null,
  ].filter(Boolean);
}

function backupSettings() {
  const documents = checkbox(tr("Documents"), true, tr("Invoice records and original PDFs."));
  const settings = checkbox(tr("Settings"), true, tr("Organizations, integrations, and export settings."));
  const credentials = checkbox(tr("Saved credentials and custom plugins"), false, tr("Includes passwords, tokens, and TOTP secrets in the unencrypted ZIP. Credentials of data providers and the ERP connection are not included."));
  const download = h("a", { class: "btn primary", target: "_blank", rel: "noopener" }, tr("Download backup"));
  const updateDownload = () => {
    credentials.input.disabled = !settings.input.checked;
    if (!settings.input.checked) credentials.input.checked = false;
    const enabled = documents.input.checked || settings.input.checked;
    download.setAttribute("aria-disabled", String(!enabled));
    if (enabled) {
      download.href = instancePath("/api/backup?" + new URLSearchParams({
        documents: documents.input.checked,
        settings: settings.input.checked,
        credentials: credentials.input.checked,
      }));
    } else {
      download.removeAttribute("href");
    }
  };
  [documents, settings, credentials].forEach((option) => option.input.addEventListener("change", updateDownload));
  updateDownload();

  const file = h("input", { type: "file", accept: ".zip,application/zip", "aria-label": tr("BillCraft backup ZIP") });
  const picker = filePicker(file);
  const result = h("div", { role: "status", class: "small muted" });
  const restore = h("button", { class: "btn primary", disabled: true, onclick: async () => {
    const archive = file.files[0];
    if (!archive) return;
    restore.disabled = true;
    file.disabled = true;
    result.textContent = tr("Uploading and verifying backup…");
    try {
      const response = await fetch(instancePath("/api/backup/restore"), {
        method: "POST", headers: { "Content-Type": "application/zip" }, body: archive,
      });
      if (response.status === 401) { showLogin(); refreshLogin(); return; }
      const data = await response.json();
      if (!response.ok) throw new Error(serverText(data.error) || tr("Could not restore the backup."));
      file.value = "";
      picker.update();
      result.replaceChildren(
        h("p", {}, trParts`Backup restored to ${h("code", {}, data.dataDir)}.`),
        h("p", {}, trParts`Start BillCraft with ${h("code", {}, "--data")} pointing to this folder, or set ${h("code", {}, tr("BC_DATA_DIR"))} on your server.`));
    } catch (error) {
      result.textContent = error.message;
    } finally {
      file.disabled = false;
      restore.disabled = !file.files.length;
    }
  } }, tr("Restore to new folder"));
  file.addEventListener("change", () => { restore.disabled = !file.files.length; result.textContent = ""; });

  const scheduled = h("div", {}, h("p", { class: "muted" }, tr("Loading…")));
  const content = h("div", { class: "content", style: "max-width:820px" },
    h("div", { class: "section-title" }, icon("download"), tr("Backup")),
    h("div", { class: "card" },
      h("p", {}, tr("Download one ZIP for this installation, including every organization.")),
      documents, settings, credentials,
      h("div", { style: "margin-top:12px" }, download)),
    h("div", { class: "section-title" }, icon("clock"), tr("Scheduled backups")),
    scheduled,
    h("div", { class: "section-title" }, icon("upload"), tr("Restore")),
    h("div", { class: "card" },
      h("p", {}, tr("Restore a trusted BillCraft ZIP to a separate data folder. This installation stays active.")),
      h("div", { class: "row" }, picker, restore), result));
  content.headActions = h("div");
  const load = async () => {
    try {
      const data = await api("GET", "/api/backup/schedule");
      if (content.isConnected) scheduled.replaceChildren(...backupSchedule(data, load, content));
    } catch (error) { scheduled.replaceChildren(h("p", { class: "notice", role: "alert" }, error.message)); }
  };
  queueMicrotask(load);
  return content;
}

const WEEKDAYS = [tr("Monday"), tr("Tuesday"), tr("Wednesday"), tr("Thursday"), tr("Friday"), tr("Saturday"), tr("Sunday")];

function fileSize(bytes) {
  const units = [tr("bytes"), "KB", "MB", "GB", "TB"];
  const power = bytes < 1000 ? 0 : Math.min(units.length - 1, Math.floor(Math.log10(bytes) / 3));
  return `${(bytes / 1000 ** power).toLocaleString(locale, { maximumFractionDigits: power ? 1 : 0 })} ${units[power]}`;
}

/** What happened last and what happens next. */
function backupStatus({ settings, inside_data, running, next, last, failed }) {
  return [
    settings.paused ? h("p", { class: "notice" }, tr("The backups are paused, because this installation was restored from a backup. Save these settings to turn them on again.")) : null,
    failed ? h("p", { class: "notice", role: "alert" }, tr`The backup from ${fmtTime(failed.at)} failed. ${serverText(failed.error)}`) : null,
    inside_data ? h("p", { class: "notice" }, tr("The backup folder is inside the BillCraft data folder. If that disk is lost, the backups are lost as well. Choose a folder on another disk.")) : null,
    h("p", {}, running ? tr("A backup is running…") : last ? [tr("Last backup: "), h("b", {}, fmtTime(last.at)), `, ${fileSize(last.size)}, `, h("code", {}, last.name)] : tr("There is no backup yet.")),
    next ? h("p", { class: "muted small" }, tr`Next backup: ${fmtTime(next)}`) : null,
  ].filter(Boolean);
}

function backupSchedule(data, redraw, content) {
  const { settings } = data;
  const org = S.orgs.find((entry) => entry.id === currentOrg) || {};
  const every = sel(settings.every, [["off", tr("Off")], ["daily", tr("Every day")], ["weekly", tr("Every week")]], { "aria-label": tr("Schedule") });
  const weekday = sel(String(settings.weekday), WEEKDAYS.map((day, index) => [String(index), day]), { "aria-label": tr("Day") });
  const hour = inp(String(settings.hour), { type: "number", min: 0, max: 23, "aria-label": tr("Hour") });
  // Nothing was saved yet, so this only suggests the time zone that is known already.
  const zone = inp(settings.folder ? settings.timezone : settings.timezone || org.timezone, { placeholder: tr("Time zone of the server"), list: "backup-time-zones", "aria-label": tr("Time zone") });
  const zones = h("datalist", { id: "backup-time-zones" }, (Intl.supportedValuesOf?.("timeZone") || []).map((value) => h("option", { value })));
  const folder = inp(settings.folder, { placeholder: "/backups", autocomplete: "off", "aria-label": tr("Folder") });
  const keep = inp(String(settings.keep), { type: "number", min: 1, max: 1000, "aria-label": tr("Backups to keep") });
  const credentials = checkbox(tr("Saved credentials and custom plugins"), settings.credentials, tr("Includes passwords, tokens, and TOTP secrets in the unencrypted ZIP. Everyone who can read the folder can use them. Credentials of data providers and the ERP connection are not included."));
  const day = rowItem(tr("Day"), null, weekday);
  const draw = () => { day.hidden = every.value !== "weekly"; };
  every.addEventListener("change", draw);
  draw();
  const values = () => ({ every: every.value, weekday: Number(weekday.value), hour: Number(hour.value), timezone: zone.value.trim(),
    folder: folder.value.trim(), keep: Number(keep.value), credentials: credentials.input.checked });

  const status = h("div", { role: "status" });
  let timer;
  const now = h("button", { class: "btn", onclick: async () => {
    now.disabled = true;
    try { show(await api("POST", "/api/backup/schedule/run")); } catch (error) { fail(error); now.disabled = false; }
  } }, tr("Back up now"));
  // Only this part changes while a backup runs, so nothing that a person enters is lost.
  const show = (current) => {
    clearTimeout(timer);
    status.replaceChildren(...backupStatus(current));
    now.disabled = current.running || current.settings.paused || !current.settings.folder;
    if (current.running) timer = setTimeout(refresh, 2000);
  };
  const refresh = async () => {
    if (!status.isConnected) return;
    try { show(await api("GET", "/api/backup/schedule")); } catch { timer = setTimeout(refresh, 5000); }
  };
  show(data);

  const edited = tracked(values);
  content.headActions.replaceChildren(saveBar(content, {
    changed: () => settings.paused || edited(), hint: settings.paused ? tr("Save to turn the backups on again") : tr("Unsaved changes"),
    save: async () => { await api("PUT", "/api/backup/schedule", values()); clearTimeout(timer); toast(tr("Saved")); await redraw(); },
  }));
  return [
    h("p", { class: "muted" }, tr("BillCraft writes the ZIP for the whole installation to a folder by itself. It has the documents and settings of every organization, and you can restore it like a downloaded one.")),
    h("div", { class: "card", style: "margin-bottom:12px" }, status, h("div", { style: "margin-top:12px" }, now)),
    h("div", { class: "rows" }, rowItem(tr("Schedule"), null, every), day,
      rowItem(tr("Hour"), tr("Hour of the day, from 0 to 23. If BillCraft is closed at this time, it makes the backup after its next start."), hour),
      rowItem(tr("Time zone"), null, h("div", {}, zone, zones)),
      rowItem(tr("Folder"), tr("Full path of an existing folder on the computer or server that runs BillCraft. Best on another disk."), folder),
      rowItem(tr("Backups to keep"), tr("After a new backup is complete, BillCraft removes its oldest ones from this folder. It never removes other files."), keep)),
    h("div", { class: "card", style: "margin-top:12px" }, credentials),
  ];
}

function generalSettings() {
  const org = S.orgs.find((o) => o.id === currentOrg) || {};
  const name = inp(org.name), vat = inp(org.vat_number, { placeholder: tr("Enter your VAT number (optional)") }), skip = h("input", { type: "date", value: org.skip_before || "" });
  const zone = inp(org.timezone, { placeholder: tr("Time zone of the server"), list: "time-zones" });
  const grace = h("input", { type: "number", min: 0, max: 365, value: org.overdue_after_days || 0 });
  const higher = h("input", { type: "number", min: 0, max: 1000, value: org.price_notice_percent ?? 30 });
  const theme = sel(S.settings.theme, [["system", tr("System")], ["light", tr("Light")], ["dark", tr("Dark")]], { onchange: async (e) => { try { await api("PUT", "/api/settings", { theme: e.target.value }); await reload("settings"); } catch (error) { fail(error); } } });
  const vendorFilters = h("input", { type: "checkbox", role: "switch", checked: S.settings.show_vendor_filters !== false, "aria-label": tr("Show vendor invoice filters"),
    onchange: async (e) => {
      try {
        await api("PUT", "/api/settings", { show_vendor_filters: e.target.checked });
        await reload("settings"); render(); toast(tr("Saved"));
      } catch (e) { fail(e); }
    } });
  // Keep the inputs mounted: native date controls can fire change for each year digit.
  const saveOrg = async (key, value) => { try { await api("PATCH", `/api/orgs/${org.id}`, { [key]: value }); toast(tr("Saved")); await reload("orgs", "state", ...(key.startsWith("price_notice") ? ["docs"] : [])); } catch (e) { fail(e); } };
  for (const [key, el] of Object.entries({ name, vat_number: vat, skip_before: skip, timezone: zone, overdue_after_days: grace, price_notice_percent: higher })) {
    el.addEventListener("change", () => saveOrg(key, [grace, higher].includes(el) ? Number(el.value) : el.value));
  }
  return h("div", { class: "content", style: "max-width:820px" }, lockedUnless(may("organizations:change"),
    h("div", { class: "section-title" }, icon("building"), tr("Organization")),
    h("div", { class: "rows" }, rowItem(tr("Name"), null, name), rowItem(tr("VAT Number"), tr("It is used to detect if an invoice includes your VAT number."), vat),
      rowItem(tr("Days until overdue"), tr("An unpaid invoice counts as overdue this many days after its due date."), grace),
      rowItem(tr("Point out higher invoices"), tr("From how many percent above the usual amount of a vendor. Auto Accept leaves these to you. 0 turns it off."), higher),
      rowItem(tr("Time zone"), tr("It decides when a scheduled month ends. For example Europe/Vienna."), h("div", {}, zone, h("datalist", { id: "time-zones" }, (Intl.supportedValuesOf?.("timeZone") || []).map((value) => h("option", { value })))))),
    h("div", { class: "section-title" }, icon("download"), tr("Download Settings")),
    h("div", { class: "rows" }, rowItem(tr("Skip documents before this date"), tr("Documents older than this date will not be downloaded"), skip))),
    h("div", { class: "section-title" }, icon("sparkle"), tr("Appearance")),
    !can("admin") ? h("div", { class: "rows" }, languageRow()) : [h("div", { class: "rows" }, rowItem(tr("Theme"), tr("Choose your preferred color theme"), theme), languageRow(),
      rowItem(tr("Show vendor invoice filters"), tr("Show vendors in the invoice sidebar alongside your integrations."), vendorFilters),
      rowItem(tr("App icon"), tr("Grey and purple switch between their dark and light version with the theme."), h("div", { class: "row" },
        [["green", tr("Green")], ["grey", tr("Grey")], ["purple", tr("Purple")]].map(([k, l]) => h("button", {
          class: "tile" + ((S.settings.app_icon || "green") === k ? " on" : ""), style: "flex-direction:column;gap:6px;padding:8px 12px",
          onclick: async () => { await api("PUT", "/api/settings", { app_icon: k }); await reload("settings", "state"); render(); toast(tr("App icon changed")); },
        }, h("img", { src: iconUrl(k), alt: "", style: "width:44px;height:44px" }), h("span", { class: "small" }, l)))))),
    h("div", { class: "section-title" }, icon("scan"), tr("Text recognition")),
    h("div", { class: "rows" }, rowItem(tr("Payment slips and invoice fields"), tr("A provider reads them from new PDFs. Every value stays a suggestion until you review it."),
      h("a", { class: "btn", href: "#/settings/plugins/ocr" }, tr("Choose provider")))),
    h("div", { class: "section-title" }, icon("trash"), tr("Danger Zone")),
    h("div", { class: "rows" }, rowItem(tr("Delete organization"), tr("Permanently delete this organization with its invoices, vendors, integrations and export destinations."),
      h("button", { class: "btn danger", disabled: S.orgs.length < 2, title: S.orgs.length < 2 ? tr("The last organization can't be removed") : "", onclick: () => confirmBox(tr("Delete organization"), tr`Delete ${org.name} and everything in it? This can't be undone.`, tr("Delete"), async () => {
        await api("DELETE", `/api/orgs/${org.id}`); toast(tr`${org.name} has been deleted`); currentOrg = ""; localStorage.removeItem("billcraft-org"); await reload(); location.hash = "#/orgs"; render();
      }) }, tr("Delete"))))],
  );
}

// The key is stored encrypted for one address, and BillCraft never shows it again.
function ocrSetup(id, plugin) {
  const org = currentOrg;
  const wrap = h("div", { class: "content plugin-setup" }, h("p", { class: "muted" }, tr("Loading…")));
  wrap.headActions = h("div");
  const path = "/api/payment-ocr";
  // One action at a time, in the order of the clicks and also after the page is drawn again, because
  // turning it off must not race with saving, and a test needs its form for the result.
  // Changes also wait for those of a page that was left, but not for its tests, which can take long.
  let queue = Promise.resolve(), waiting = 0;
  const locked = (work, changes = true) => {
    waiting += 1;
    wrap.inert = wrap.headActions.inert = true;
    const run = Promise.all([queue, changes && ocrSetup.changes]).then(() => {
      if (org !== currentOrg) throw new Error(tr("The organization changed, so nothing was sent."));
      return work();
    }).finally(() => {
      waiting -= 1;
      wrap.inert = wrap.headActions.inert = waiting > 0;
    });
    queue = run.catch(() => {});
    if (changes) ocrSetup.changes = queue;
    return run;
  };
  const draw = (settings, message) => {
    wrap.headActions.replaceChildren();
    const info = settings.plugins[id];
    const chosen = settings.plugin === id;
    const active = chosen && settings.enabled;
    const status = setupStatus(message);
    const button = (label, action, kind = "") => h("button", { class: `btn ${kind}`, onclick: async (event) => {
      const target = event.currentTarget;
      target.disabled = true;
      try { await locked(action); } finally { target.disabled = false; }
    } }, label);
    const send = async (method, url, payload, done) => {
      if (org !== currentOrg) return;
      try {
        const updated = await api(method, url, payload);
        if (org === currentOrg) draw(updated, done(updated));
      } catch (error) { status.textContent = error.message; }
    };
    // Everything except the switch stays as it is until the plugin is back.
    if (!info) {
      wrap.replaceChildren(...[status, h("div", { class: "row" }, pluginMissing("ocr", id, chosen ? tr("The settings stay. New PDFs wait until you install it.") : "")),
        active ? h("div", { class: "row" }, button(tr("Turn off"), () => send("PUT", path, { enabled: false, plugin: id }, () => tr("Text recognition is off")))) : null].filter(Boolean));
      return status;
    }
    const draft = chosen ? { values: { ...settings.values }, template: settings.template, key_env: settings.key_env } : { values: {}, template: settings.template };
    const saved = settings.saved_keys?.[id];
    const inputs = {};
    const requests = h("div");
    // The provider's own addresses are fixed. The others are what the person enters.
    const fixed = !info.local && Object.keys(info.address.values).length > 0;
    const entered = (name) => inputs[name].value.trim();
    const address = () => info.local ? null : fixed ? info.address.values[entered(info.address.setting)] : entered(info.address.setting);
    const account = info.key?.type === "google-service-account";
    const showAddress = () => requests.replaceChildren(setupRequests(info.local ? [] : [[tr("Recognize a PDF"), `POST ${address() || tr("the address above")}`],
      ...(account ? [[tr("Sign in with the service account"), "POST https://oauth2.googleapis.com/token"]] : [])]));
    const fields = info.settings.map((setting) => {
      const value = draft.values[setting.id] ?? setting.default;
      const attrs = { "aria-label": pluginText(setting.label, plugin?.definition) };
      const known = setting.options.some(([option]) => option === value);
      inputs[setting.id] = setting.type === "choice" ? sel(known ? value : setting.options[0][0], setting.options.map(([option, label]) => [option, pluginText(label, plugin?.definition)]), { ...attrs, onchange: () => showAddress() })
        : inp(value, { ...attrs, oninput: () => showAddress() });
      return field(pluginText(setting.label, plugin?.definition), inputs[setting.id], pluginText(setting.hint, plugin?.definition));
    });

    const keyLabel = account ? tr("Service account (JSON file)") : tr("API key");
    const keyName = account ? tr("service account") : tr("API key");
    const problem = serverText(settings.key_problem);
    const placeholder = saved ? tr("Saved. Enter a new one to replace it.") : chosen && settings.key_source === "server" ? tr("Provided by the server") : "";
    const key = problem || info.local ? null : account ? h("input", { type: "file", accept: ".json,application/json", "aria-label": keyLabel })
      : h("input", { type: "password", autocomplete: "new-password", "aria-label": keyLabel, placeholder });
    const plainHttp = info.settings.some((setting) => setting.privateHttp);
    const keyHint = [info.key?.optional ? tr("Only if your server needs one.") : "", plainHttp ? tr("An HTTP address receives it unencrypted.") : "",
      tr("Stored encrypted for this organization and address. BillCraft never shows it again."), account ? placeholder : ""].filter(Boolean).join(" ");
    const enteredKey = async () => account ? key?.files?.[0]?.text() : key?.value.trim();
    const outdated = !saved ? active && settings.key_removed ? tr`The saved ${keyName} was deleted together with the plugin. PDFs wait until you enter one${info.key?.optional ? tr(" or save without one") : ""}.` : null : !saved.readable ? tr`BillCraft cannot decrypt the saved ${keyName}. Enter it again or remove it.`
      : chosen && settings.address !== saved.address ? tr`The saved ${keyName} is for ${saved.address}, so BillCraft does not use it. Enter it again or remove it.` : null;
    const environment = inp(draft.key_env || info.keyVariable || "", { "aria-label": tr("Environment variable") });

    const limit = inp(settings.monthly_page_limit ?? "", { type: "number", min: 0, max: 4294967295, step: 1, "aria-label": tr("Monthly page limit"), placeholder: tr("Unlimited") });
    const usage = tr`${settings.usage_month} (UTC): ${settings.pages_used || 0} pages sent${settings.pages_remaining == null ? "" : tr`, ${settings.pages_remaining} remaining`}.`;

    const request = (enabled) => {
      const values = Object.fromEntries(Object.keys(inputs).map((name) => [name, entered(name)]));
      return { enabled, plugin: id, values, key_env: environment.value.trim() || info.keyVariable || "",
        ...(info.local ? {} : { monthly_page_limit: limit.value === "" ? null : Number(limit.value), template: draft.template ?? null }),
        ...(enabled && fixed ? { address: address() } : {}) };
    };
    const save = async (enabled, draftOnly = false) => {
      if (org !== currentOrg) return;
      const pages = limit.value === "" ? null : Number(limit.value);
      if (limit.validity?.badInput || (pages !== null && (!Number.isInteger(pages) || pages < 0 || pages > 4294967295))) {
        status.textContent = tr("Enter a whole number of pages, or leave the field empty for no limit.");
        return;
      }
      try {
        const payload = request(enabled);
        if (draftOnly) payload.draft = true;
        payload.revision = settings.revision;
        const secret = await enteredKey();
        // Reading a file takes a moment, and requests go to the organization that is open.
        if (org !== currentOrg) return;
        if (secret) payload.key = secret;
        testResults.delete(id);
        await send("PUT", path, payload, (updated) => !enabled ? tr("Saved") : !updated.key_configured ? tr`Saved, but the ${keyName} is missing. BillCraft sends nothing until you enter it.`
          : active ? tr("Saved") : info.local ? tr`${info.name} is on.` : tr`${info.name} is on. BillCraft sends new PDFs to it.`);
      } catch (error) { status.textContent = error.message; }
    };
    // The provider can charge for the sample, so only a new connection needs the test.
    const keyId = () => account ? [...(key?.files || [])].map((file) => [file.name, file.size, file.lastModified]) : key?.value.trim() ? [key.value.trim()] : [];
    const connectionNow = () => JSON.stringify([Object.keys(inputs).map(entered), environment.value.trim()]);
    const connectionBefore = connectionNow();
    const test = async () => {
      const payload = request(true), secret = await enteredKey();
      if (org !== currentOrg) throw new Error(tr("The organization changed, so nothing was tested."));
      if (secret) payload.key = secret;
      await api("POST", `${path}/test`, payload);
      return tr`${info.name} read the sample.`;
    };
    const edited = tracked(() => [request(false), keyId()]);
    // Saving without turning it on would replace a provider that is on.
    const canSave = active || !settings.enabled && !info.local;
    const turnOnLabel = active ? tr("Approve and save") : tr("Turn on"), turnOn = button(turnOnLabel, () => save(true), "primary");
    const bar = info.local && !active ? null : saveBar(wrap, {
      onState: (state) => { turnOn.textContent = state === "ready" ? turnOnLabel : tr`${turnOnLabel} untested`; turnOn.className = `btn${state === "ready" ? " primary" : ""}`; },
      changed: () => edited() || !!(active && settings.approval_required), save: canSave && (() => locked(() => active ? save(true) : save(false, true))),
      hint: active && settings.approval_required ? tr("The address needs your approval") : tr("Unsaved changes"),
      ...(info.local ? {} : { test: () => locked(test, false), kept: keptTest(id, [settings.key_configured, settings.address, settings.plugins?.[id]]), tested: connectionNow,
        // The new address of an updated plugin needs a test too.
        connection: () => (keyId().length || active && settings.approval_required || connectionNow() !== connectionBefore ? [connectionNow(), keyId()] : null) }),
    });
    if (bar) wrap.headActions.replaceChildren(bar);
    // It must always work, so it does not depend on other settings and changes none.
    const sendOff = () => send("PUT", path, { enabled: false, plugin: id }, () => tr("Text recognition is off"));
    const turnOff = () => !edited() ? sendOff()
      : confirmBox(tr("Turn off text recognition"), tr("This drops the changes on this page that are not saved."), tr("Turn off"), () => locked(sendOff));
    const removeKey = () => {
      testResults.delete(id);
      return send("DELETE", `${path}/key/${encodeURIComponent(id)}`, undefined, () => tr`The ${keyName} was removed`);
    };
    const other = settings.enabled && !chosen ? settings.plugins[settings.plugin]?.name || settings.plugin : null;
    wrap.replaceChildren(...setupLayout({
      name: info.name, website: info.homepage, description: pluginText(info.description, plugin?.definition),
      meta: [tr("Text recognition"), plugin?.included ? tr("Included with BillCraft") : tr`Version ${displayVersion(info.version)}`], state: ocrState(settings, id),
      action: active ? button(tr("Turn off"), turnOff) : null, status,
    },
    info.local ? setupSection("programs", settings.local_problem ? h("p", { class: "notice" }, `${serverText(settings.local_problem)}.`)
      : h("p", {}, tr("Poppler and Tesseract are installed.")), fields)
      : setupSection("connection",
      active && settings.problem ? h("p", { class: "notice" }, tr`${serverText(settings.problem)}. Until you save valid settings, BillCraft sends nothing.`)
        : active && settings.approval_required ? h("p", { class: "notice" }, tr("The address of this provider is not approved yet, for example because an update changed it. Check it below and approve it. Until then, BillCraft sends nothing.")) : null,
      fields, outdated ? h("p", { class: "notice" }, outdated) : null,
      key ? field(keyLabel, account ? filePicker(key) : secretField(key), keyHint) : h("p", { class: "notice" }, problem),
      key && !window.isSecureContext ? h("p", { class: "notice" }, tr`This page uses HTTP. Others in your network could read the ${keyName} while you test or save it. Open BillCraft over HTTPS or on the server itself first.`) : null,
      h("p", { class: "muted small" }, tr`Test connection sends a sample invoice with one page to ${info.name}, which counts as a page and may cost as much as one.`),
      saved ? h("div", { class: "row" }, button(tr`Remove ${keyName}`, removeKey)) : null,
      bar.testRow,
      // Only the providers that were part of BillCraft before can use one.
      info.keyVariable == null || !can("admin") ? null : h("details", {}, h("summary", {}, tr("Use an environment variable instead")),
        field(tr("Environment variable"), environment, [tr("The name of a variable on the server, not the key itself. A saved key takes precedence."),
          account ? tr("It contains the JSON or the path of its file.") : fixed ? "" : tr("It also needs a variable with the same name and _ORIGIN that contains the address.")].filter(Boolean).join(" ")))),
    setupSection(info.local ? "localRequests" : "requests", requests, info.about ? h("p", { class: "muted" }, pluginText(info.about, plugin?.definition)) : null),
    info.local && !(active && fields.length) ? null : setupSection("options", info.local ? null : field(tr("Monthly page limit"), limit, tr`Counts all providers of this organization, and repeated attempts again. 0 stops new requests. ${usage}`),
      info.recognizesFields ? invoiceTemplateEditor(draft, settings.template_fields, info.name, (template) => ({ plugin: id, values: Object.fromEntries(Object.keys(inputs).map((name) => [name, entered(name)])), template })) : null,
      active && settings.approval_required ? h("div", { class: "row" }, turnOn) : null),
    active ? null : setupSection(info.local ? "localEnable" : "enable",
      h("p", {}, trParts`${info.local ? tr("BillCraft then reads each new PDF with this plugin.") : tr("BillCraft then sends each new PDF to this provider.")} For earlier invoices, start the analysis in their preview.`, other ? tr` This replaces ${other}.` : ""),
      h("div", { class: "row" }, turnOn)),
    plugin && !plugin.included && managesPlugin(plugin) ? setupSection("remove", h("p", { class: "muted" }, tr("This also deletes the saved keys for it. The settings and the results stay.")),
      h("div", { class: "row" }, button(tr("Delete plugin"), () => deletePlugin(plugin), "danger"))) : null));
    showAddress();
    return status;
  };
  Promise.resolve(ocrSetup.changes).then(() => api("GET", path)).then((settings) => { if (org === currentOrg) draw(settings); },
    (error) => { if (org === currentOrg) wrap.replaceChildren(h("p", { class: "notice" }, error.message)); });
  return wrap;
}

function invoiceTemplateEditor(draft, catalog, provider, request) {
  const factory = catalog.map(([path]) => path);
  const descriptions = new Map(catalog);
  const groups = {
    invoice_details: tr("Invoice details"), issuer: tr("Vendor details"), recipient: tr("Bill to"),
    totals: tr("Totals"), items: tr("Line items"), tax_breakdown: tr("Tax breakdown"), payment_details: tr("Printed accounts"),
  };
  const labels = { iban: "IBAN", bic: "BIC", po_number: tr("Purchase order number"), vat_number: tr("VAT number"), total_due: tr("Outstanding balance"),
    invoice_number: tr("Invoice number"), issue_date: tr("Issue date"), due_date: tr("Due date"), payment_terms: tr("Payment terms"), project: tr("Project"), name: tr("Name"), address: tr("Address"),
    email: tr("Email"), tax_number: tr("Tax number"), phone: tr("Phone"), website: tr("Website"), attention: tr("Attention"), subtotal: tr("Subtotal"), total: tr("Total"), currency: tr("Currency"),
    description: tr("Description"), quantity: tr("Quantity"), unit_price: tr("Unit price"), tax_rate: tr("Tax rate"), amount: tr("Amount"), rate: tr("Rate"), taxable_amount: tr("Taxable amount"), tax_amount: tr("Tax amount"),
    payment_method: tr("Payment method"), bank_name: tr("Bank name"), payee: tr("Payee"), reference: tr("Reference"), remittance: tr("Remittance"),
  };
  const title = (name) => groups[name] || labels[name] || name.replaceAll("_", " ").replace(/^./, (letter) => letter.toUpperCase());
  const groupOf = (path) => path.split(".")[0];
  const body = h("div", { class: "invoice-template-editor" });
  const preview = h("div", { class: "invoice-schema-preview", "aria-live": "polite" });
  const editor = h("details", { class: "invoice-template" },
    h("summary", { class: "rowi" }, h("span", { class: "t" },
      tr("Invoice template"), h("span", { class: "d" }, tr`Choose and reorder the invoice fields that ${provider} extracts.`))),
    h("div", { class: "invoice-template-content" },
      h("p", { class: "muted small" }, tr("Save recognition settings to apply the template.")),
      body, preview));
  const refresh = (focusLabel, fallbackLabel) => {
    const selected = draft.template ?? factory;
    const activeGroups = [...new Set(selected.map(groupOf))];
    const sectionNames = [...new Set([...activeGroups, ...factory.map(groupOf)])];
    const set = (next, label, fallback) => { draft.template = next; refresh(label, fallback); };
    const controls = [];
    const button = (label, text, disabled, onclick) => {
      const control = h("button", { type: "button", class: "btn sm", "aria-label": label, disabled, onclick }, text);
      controls.push([label, control]);
      return control;
    };
    preview.replaceChildren();
    body.replaceChildren(
      h("div", { class: "row invoice-template-toolbar" },
        h("strong", {}, tr`${selected.length} of ${factory.length} fields selected`), h("span", { class: "spacer" }),
        button(tr("Reset to factory defaults"), tr("Reset defaults"), draft.template == null, () => set(null)),
        button(tr("Show response schema"), tr("Show JSON schema"), false, async () => {
          const fields = draft.template ?? null;
          try {
            const schema = await api("POST", "/api/payment-ocr/template-schema", request(fields));
            if ((draft.template ?? null) === fields) preview.replaceChildren(h("pre", {}, JSON.stringify(schema, null, 2)));
          } catch (error) { fail(error); }
        })),
      ...sectionNames.map((group) => {
        const enabled = selected.filter((path) => groupOf(path) === group);
        const available = factory.filter((path) => groupOf(path) === group && !selected.includes(path));
        const index = activeGroups.indexOf(group);
        const up = tr`Move ${title(group)} section up`;
        const down = tr`Move ${title(group)} section down`;
        const moveGroup = (step, label, fallback) => {
          const order = [...activeGroups];
          [order[index], order[index + step]] = [order[index + step], order[index]];
          set(order.flatMap((name) => selected.filter((path) => groupOf(path) === name)), label, fallback);
        };
        return h("section", { class: "invoice-template-group" },
          h("div", { class: "row invoice-template-group-header" },
            h("h4", {}, title(group)),
            h("span", { class: "muted small" }, tr`${enabled.length} selected`),
            h("span", { class: "spacer" }),
            button(up, "↑", index < 1, () => moveGroup(-1, up, down)),
            button(down, "↓", index < 0 || index === activeGroups.length - 1, () => moveGroup(1, down, up))),
          h("ul", {}, ...[...enabled, ...available].map((path) => {
            const name = title(path.split(".")[1]);
            const label = `${title(group)} · ${name}`;
            const position = enabled.indexOf(path);
            const up = tr`Move ${label} up`;
            const down = tr`Move ${label} down`;
            const move = (step, focus, fallback) => {
              const next = [...selected];
              const from = next.indexOf(path);
              const to = next.indexOf(enabled[position + step]);
              [next[from], next[to]] = [next[to], next[from]];
              set(next, focus, fallback);
            };
            const included = position !== -1;
            return h("li", { class: "invoice-template-row" },
              h("div", {}, h("strong", {}, name), h("div", { class: "muted small" }, descriptions.get(path))),
              h("div", { class: "row" },
                included ? button(up, "↑", position === 0, () => move(-1, up, down)) : null,
                included ? button(down, "↓", position === enabled.length - 1, () => move(1, down, up)) : null,
                included
                  ? button(tr`Remove ${label}`, tr("Remove"), false, () => set(selected.filter((id) => id !== path), tr`Add ${label}`))
                  : button(tr`Add ${label}`, tr("Add"), false, () => set([...selected, path], tr`Remove ${label}`))));
          })));
      }),
      h("p", { class: "muted small" }, tr("Payment-slip fields and QR location hints are included automatically.")));
    const enabledControl = (target) => controls.find(([label, control]) => label === target && !control.disabled)?.[1];
    (enabledControl(focusLabel) ?? enabledControl(fallbackLabel))?.focus();
  };
  refresh();
  return editor;
}

/** What a key may do: label, hint, and the scopes of each level with the role or right that it needs. */
const KEY_PERMISSIONS = [
  { label: tr("Invoices and vendors"), hint: tr("Change: correct, tag, accept and answer questions"), levels: [[tr("Read"), ["read"]], [tr("Change"), ["read", "edit"], "editor"]] },
  { label: tr("Add PDFs"), levels: [[tr("Allowed"), ["upload"], "editor"]] },
  { label: tr("Collect invoices"), levels: [[tr("Allowed"), ["collect"], "editor"]] },
  { label: tr("ERP transfers"), hint: tr("Preview and send. Also reads invoices"), levels: [[tr("Allowed"), ["read", "erp"], "editor"]] },
  { label: tr("Payment data"), hint: tr("Amounts and payments for reports"), levels: [[tr("Read"), ["finance"]]] },
  { label: tr("Notices from the ERP"), hint: tr("For the BillCraft page in ERPNext and Odoo"), levels: [[tr("Allowed"), ["notify"], "admin"]] },
  { label: tr("Tags"), hint: tr("Change: create, rename and delete. Keys that read invoices see tags anyway"), settings: true, levels: [[tr("Change"), ["tags:change"], "tags:change"]] },
  { label: tr("Tagging rules"), settings: true, levels: [[tr("Read"), ["rules:read"]], [tr("Change"), ["rules:change"], "rules:change"]] },
  { label: tr("ERP mappings and sync"), hint: tr("Change: also send existing invoices and decide about ERP vendors"), settings: true, levels: [[tr("Read"), ["mappings:read"], "mappings:read"], [tr("Change"), ["mappings:change"], "mappings:change"]] },
  { label: tr("Integrations"), hint: tr("Without their passwords"), settings: true, levels: [[tr("Read"), ["integrations:read"], "integrations:read"], [tr("Change"), ["integrations:change"], "integrations:change"]] },
  { label: tr("Plugins"), hint: tr("Change: install, update and delete, from the sources of this server"), settings: true, levels: [[tr("Read"), ["plugins:read"], "plugins:read"], [tr("Change"), ["plugins:change"], "plugins:change"]] },
  { label: tr("Organizations"), hint: tr("Change: also add one"), settings: true, levels: [[tr("Read"), ["organizations:read"], "organizations:read"], [tr("Change"), ["organizations:change"], "organizations:change"]] },
  { label: tr("Plugin development (MCP)"), hint: tr("For all organizations. Reaches signed-in pages and plugins that use saved passwords"), settings: true, levels: [[tr("Allowed"), ["plugins:develop"], "admin"]] },
  { label: tr("Server settings"), hint: tr("Without passwords"), settings: true, levels: [[tr("Read"), ["server:read"], "admin"]] },
  { label: tr("Backups"), hint: tr("In the backup folder of the server"), settings: true, levels: [[tr("Create"), ["backups:create"], "admin"]] },
];

const ALL_ORGANIZATIONS = "*";

/** The highest level of a permission that these scopes reach, or 0. */
function keyLevel(permission, scopes) {
  return permission.levels.findLastIndex(([, needed]) => needed.every((scope) => scopes.includes(scope))) + 1;
}

function keyPills(scopes) {
  const found = KEY_PERMISSIONS.map((permission) => [permission.label, permission.levels[keyLevel(permission, scopes) - 1]?.[0]]);
  return h("div", { class: "row", style: "flex-wrap:wrap;gap:5px;margin-top:7px" }, found.filter(([, level]) => level).map(([label, level]) => h("span", { class: "pill" }, `${label}: ${level}`)));
}

const keyOrganization = (key) => key.all_organizations ? tr("All organizations") : S.orgs.find((org) => org.id === key.org_id)?.name || tr("Organization without access");
const keyUsed = (key) => key.last_used_at ? tr`Last used ${fmtTime(key.last_used_at)}` : tr("Never used");

/** A key in a list, with its permissions and some buttons. */
function keyRow(key, details, ...buttons) {
  return rowItem(key.label, [details.join(" · "), keyPills(key.scopes)], h("div", { class: "row" }, buttons));
}

/** Every key of this server. People create them under their own account. */
function apiCredentialsSettings() {
  const section = h("section", { class: "settings-section" }, h("div", { class: "section-title" }, tr("Keys of everyone")));
  if (!S.state.passwordProtected) {
    section.append(h("p", { class: "muted" }, tr("Keys belong to people. To create one, set BC_PASSWORD on the server, restart it, and create your own sign-in.")));
    return section;
  }
  const list = h("div", { class: "rows", "aria-live": "polite" });
  const refresh = async () => {
    const keys = (await api("GET", "/api/credentials")).filter((key) => !key.revoked_at);
    list.replaceChildren(...keys.map((key) => keyRow(key, [key.owner ? key.owner_name : tr("Without an owner, from an earlier version"), keyOrganization(key), ...key.owner || key.last_used_at ? [keyUsed(key)] : []],
      removeKeyButton(key, "/api/credentials", refresh))));
    if (!keys.length) list.append(h("p", { class: "muted", style: "padding:0 18px" }, tr("No keys yet.")));
  };
  section.append(h("p", { class: "muted" }, trParts`People create keys under ${h("a", { href: "#/account" }, tr("Your account"))}. Here you see all of them and can remove any.`), list);
  refresh().catch((error) => { list.textContent = error.message; });
  return section;
}

function removeKeyButton(key, path, removed) {
  return h("button", { class: "btn sm danger", "aria-label": tr`Remove ${key.label}`, onclick: () => confirmBox(tr("Remove key"), tr`Programs that use “${key.label}” lose access at once.`, tr("Remove"), async () => {
    await adminRequest("DELETE", `${path}/${encodeURIComponent(key.id)}`);
    await removed();
  }) }, tr("Remove"));
}

/** The keys on a person's own page. */
function ownKeys() {
  const list = h("div", { class: "rows", "aria-live": "polite" });
  const refresh = async () => {
    const keys = await api("GET", "/api/account/keys");
    list.replaceChildren(...keys.map((key) => keyRow(key, [keyOrganization(key), keyUsed(key)],
      h("button", { class: "btn sm", "aria-label": tr`Permissions of ${key.label}`, onclick: () => keyDialog(key, refresh) }, tr("Permissions")), removeKeyButton(key, "/api/account/keys", refresh))));
    if (!keys.length) list.append(h("p", { class: "muted", style: "padding:0 18px" }, tr("No keys yet.")));
  };
  queueMicrotask(() => refresh().catch(fail));
  return h("section", { class: "settings-section own-keys", style: "margin-top:24px" },
    h("div", { class: "section-title" }, icon("code"), tr("Keys for programs and AI assistants"), h("span", { style: "flex:1" }), h("button", { class: "btn sm primary", onclick: () => keyDialog(null, refresh) }, icon("plus"), tr("New key"))),
    h("p", { class: "muted" }, tr("With a key, a program works in your name, such as the command line tool, an AI assistant or your own script. It may do what you choose here, and never more than you.")), list);
}

function keyDialog(key, saved) {
  const name = inp(key?.label, { maxlength: 100, "aria-label": tr("Name"), placeholder: tr("For example: Claude on my laptop") });
  // An organization that is gone stays empty, so that saving never widens the key by itself.
  const chosen = key?.all_organizations ? ALL_ORGANIZATIONS : key?.org_id || currentOrg, known = chosen === ALL_ORGANIZATIONS || S.orgs.some((org) => org.id === chosen);
  const organization = sel(known ? chosen : "", [...known ? [] : [["", tr("Choose an organization")]], ...S.orgs.map((org) => [org.id, org.name]), [ALL_ORGANIZATIONS, tr("All my organizations, including new ones")]], { "aria-label": tr("Organization") });
  const choices = KEY_PERMISSIONS.flatMap((permission) => {
    const levels = permission.levels.filter(([, , needed]) => !needed || (needed.includes(":") ? may(needed) : can(needed)));
    return !levels.length ? [] : { ...permission, levels, select: sel(String(Math.min(keyLevel(permission, key?.scopes || []), levels.length)), [["0", tr("No access")], ...levels.map(([label], index) => [String(index + 1), label])], { "aria-label": permission.label }) };
  });
  const table = (settings) => {
    const rows = choices.filter((choice) => !!choice.settings === settings);
    return rows.length ? h("div", { class: "rows key-permissions" }, rows.map((choice) => rowItem(choice.label, choice.hint, choice.select))) : null;
  };
  const settingsTable = table(true);
  modal(key ? tr`Permissions of “${key.label}”` : tr("New key"), [
    h("div", { class: "key-columns" }, field(tr("Name"), name), field(tr("Organization"), organization)),
    h("div", { class: "key-columns" },
      h("div", {}, h("div", { class: "section-title" }, tr("Daily work")), table(false)),
      h("div", {}, settingsTable ? [h("div", { class: "section-title" }, tr("Settings")),
        S.settings.programs_manage_settings ? null : h("p", { class: "notice small" }, can("admin") ? trParts`These have no effect yet, because programs may not manage settings on this server. You can allow it under ${h("a", { href: "#/settings/server", onclick: (event) => event.target.closest(".modal-back").remove() }, tr("Settings → Server"))}.`
          : tr("These have no effect yet, because programs may not manage settings on this server. An administrator can allow it.")),
        settingsTable] : null,
      h("p", { class: "muted small" }, tr("Only in the web interface: passwords and keys, bank details, people, and approving what a plugin may do.")))),
  ], [{ label: key ? tr("Save") : tr("Create and download"), class: "primary", onclick: async () => {
    if (!name.value.trim()) throw new Error(tr("Enter a name"));
    if (!organization.value) throw new Error(tr("Choose an organization"));
    const scopes = [...new Set(choices.flatMap(({ levels, select }) => levels[Number(select.value) - 1]?.[1] || []))];
    if (!scopes.length) throw new Error(tr("Choose at least one permission"));
    const input = { label: name.value.trim(), org_id: organization.value === ALL_ORGANIZATIONS ? null : organization.value, scopes };
    if (key) await adminRequest("PUT", `/api/account/keys/${encodeURIComponent(key.id)}`, input);
    else await createKey(input);
    await saved();
  } }], true);
  name.focus();
}

/** Downloads the new key, which BillCraft cannot show again, and explains how to use it. */
async function createKey(input) {
  const response = await fetch(instancePath("/api/account/keys"), { method: "POST", headers: { "Content-Type": "application/json", "X-BillCraft-Admin": "1" }, body: JSON.stringify(input) });
  if (!response.ok) throw new Error(serverText((await response.json().catch(() => null))?.error) || tr`Request failed (${response.status})`);
  const url = URL.createObjectURL(await response.blob()), file = "~/Downloads/billcraft-token.txt";
  h("a", { href: url, download: "billcraft-token.txt" }).click();
  setTimeout(() => URL.revokeObjectURL(url), 60_000);
  const server = new URL(instancePath("/"), location.href).href;
  const orgs = S.orgs.filter((org) => !input.org_id || org.id === input.org_id);
  const names = new Set();
  const profile = (org) => {
    const name = org.name.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "") || "billcraft";
    let unique = name;
    for (let number = 2; names.has(unique); number++) unique = `${name}-${number}`;
    names.add(unique);
    return unique;
  };
  const commands = [`chmod 600 ${file}`, ...orgs.map((org) => `billcraft profile add ${profile(org)} --url ${server} --org ${org.id} --credential-file ${file}`)];
  modal(tr("Key created"), [h("p", {}, tr("The key was downloaded as billcraft-token.txt. BillCraft cannot show it again, so keep the file in a safe place.")),
    h("p", {}, tr("For the command line tool, enter this on the computer with the file. Adjust the folder if you moved it.")),
    h("pre", { class: "mono", style: "white-space:pre-wrap;overflow-wrap:anywhere" }, commands.join("\n"))], [], true, tr("Close"));
}

function noAccessPage() {
  return h("main", { class: "main" }, pageHead(tr("Settings")), h("div", { class: "page-body" }, h("div", { class: "card empty" }, h("h3", {}, tr("Only for administrators")), h("div", {}, tr("Ask an administrator if something here needs a change.")))));
}

/** Chooses the language in this browser. The person's sign-in remembers it for their other devices. */
function languageChoice(attrs) {
  const choose = async (wanted) => {
    choice.disabled = true;
    try {
      // Nobody is signed in on the sign-in page. `keepLanguage` saves it after that.
      if (loginVisible) sessionStorage.setItem("billcraft-language-chosen", "yes");
      else if (S.state?.person) await api("PUT", "/api/account/language", { language: wanted });
      localStorage.setItem("billcraft-language", wanted);
      location.reload();
    } catch (error) { fail(error); choice.value = language; choice.disabled = false; }
  };
  const choice = sel(language, Object.entries(LANGUAGES), { class: "language-choice", "aria-label": tr("Language"), ...attrs, onchange: () => {
    const wanted = choice.value;
    // The page opens again, which drops changes that are not saved.
    if (!S.ui.inboxInvoiceDrafts.size && ![...paymentDrafts.values()].some((draft) => Object.keys(draft.changes).length)) return choose(wanted);
    choice.value = language;
    confirmBox(tr("Change the language?"), tr("You changed invoices, but did not save them. The changes are lost."), tr("Discard changes"), () => choose(wanted));
  } });
  return choice;
}
/** Brings the languages of the browser and the signed-in person together. True if the page opens again in another one. */
async function keepLanguage() {
  const person = S.state.person;
  if (!person) return false;
  const chosenNow = sessionStorage.getItem("billcraft-language-chosen");
  sessionStorage.removeItem("billcraft-language-chosen");
  if (!chosenNow && person.language && person.language !== language && LANGUAGES[person.language]) {
    localStorage.setItem("billcraft-language", person.language);
    location.reload();
    return true;
  }
  if (chosenLanguage && person.language !== language && (chosenNow || !person.language)) {
    await api("PUT", "/api/account/language", { language }).then(() => { person.language = language; }, () => {});
  }
  return false;
}
const languageRow = () => rowItem(tr("Language"), null, languageChoice());

/** What the person can change about their own access. */
function accountPage() {
  const person = S.state.person;
  const body = h("div", { class: "page-body" });
  const main = h("main", { class: "main" }, pageHead(tr("Your account"), null), body);
  if (!person) {
    body.append(h("p", { class: "muted" }, trParts`You use BillCraft without a sign-in. Administrators can give each person their own access under ${h("a", { href: "#/settings/people" }, tr("Settings → People"))}.`));
    return main;
  }
  const secret = (label, autocomplete) => inp("", { type: "password", "aria-label": label, autocomplete, maxlength: 1000 });
  const current = secret(tr("Current password"), "current-password"), next = secret(tr("New password"), "new-password"), again = secret(tr("Repeat the new password"), "new-password");
  const change = h("button", { class: "btn primary", onclick: async () => {
    if (next.value !== again.value) { toast(tr("The new passwords are different"), true); return; }
    change.disabled = true;
    try {
      await api("PUT", "/api/account/password", { current: current.value, new: next.value });
      for (const input of [current, next, again]) input.value = "";
      toast(tr("Password changed. Your other devices have to sign in again."));
      $(".sign-in-places")?.refresh().catch(fail);
    } catch (error) { fail(error); } finally { change.disabled = false; }
  } }, tr("Change password"));
  body.append(h("div", { class: "rows" }, rowItem(tr("Name"), tr("An administrator can change it."), h("span", {}, person.name)), rowItem(tr("Role"), ROLE_HINTS[S.state.role], h("span", {}, ROLE_LABELS[S.state.role])), languageRow()),
    h("section", { class: "settings-section" }, h("div", { class: "section-title" }, icon("key"), tr("Password")),
      h("div", { class: "rows" }, rowItem(tr("Current password"), null, current), rowItem(tr("New password"), tr("At least 10 characters."), secretField(next)), rowItem(tr("Repeat the new password"), null, again)),
      h("div", { class: "row", style: "margin-top:14px" }, change)), ...signInWays(), signInPlaces(), ownKeys());
  return main;
}

const ROLE_HINTS = {
  admin: tr("Can do everything in all organizations, including all settings. Needs a passkey or codes from an app."),
  editor: tr("Can add, review, edit, delete and export invoices, edit vendors and start collecting. Settings only as an administrator allows."),
  reader: tr("Can see and download invoices. Cannot change anything."),
};

/** Requests that decide who has access carry a header that other websites cannot send. */
async function adminRequest(method, path, body) {
  const response = await fetch(instancePath(path), { method, headers: { "Content-Type": "application/json", "X-BillCraft-Admin": "1" }, body: body && JSON.stringify(body) });
  const data = await response.json().catch(() => null);
  if (!response.ok) throw new Error(serverText(data?.error) || tr`Request failed (${response.status})`);
  return data;
}

function peopleSettings() {
  const section = h("div", { class: "page-body" });
  if (!S.state.passwordProtected) {
    section.append(h("p", { class: "muted" }, tr("Everyone who can open this BillCraft can do everything. To give people their own access, set BC_PASSWORD on the server, restart it and enter that password. You then create your own sign-in first.")));
    return section;
  }
  const list = h("div", { class: "rows", "aria-live": "polite" });
  const refresh = async () => {
    // An editor can have added an organization, which their dialog then has to offer.
    await reload("orgs");
    const { people, server_password: serverPassword, server_password_works: serverPasswordWorks } = await api("GET", "/api/people");
    const orgNames = (person) => person.all_organizations ? tr("All organizations")
      : person.organizations.map((id) => S.orgs.find((org) => org.id === id)?.name).filter(Boolean).join(", ") || tr("No organization");
    list.replaceChildren(...people.map((person) => rowItem([person.name, person.id === S.state.person?.id ? h("span", { class: "pill", style: "margin-left:8px" }, tr("You")) : null], [[ROLE_LABELS[person.role], orgNames(person), person.passkeys ? trn(person.passkeys, "1 passkey", "{0} passkeys", person.passkeys) : null, person.codes ? tr("Codes") : null, person.role === "admin" && !person.passkeys && !person.codes ? tr("Sets up a second step at the next sign-in") : null].filter(Boolean).join(" · "), person.role === "editor" && rightPills(person.rights)],
      h("div", { class: "row" }, person.passkeys || person.codes ? h("button", { class: "btn sm", "aria-label": tr`${person.name} lost their device`, onclick: () => confirmBox(tr("Lost device"), person.role === "admin" ? tr`This removes the passkeys and codes of ${person.name} and signs them out. Their password alone signs them in again, so set a new one if somebody else could know it. They then set up a new second step.` : tr`This removes the passkeys and codes of ${person.name} and signs them out. Their password alone signs them in again, so set a new one if somebody else could know it.`, tr("Remove passkeys and codes"), async () => {
        await adminRequest("DELETE", `/api/people/${encodeURIComponent(person.id)}/devices`);
        if (person.id === S.state.person?.id) return location.reload();
        await refresh();
      }) }, tr("Lost device")) : null, h("button", { class: "btn sm", "aria-label": tr`Edit ${person.name}`, onclick: () => refresh().then((people) => { const now = people.find((one) => one.id === person.id); if (now) personDialog(now, refresh); }).catch(fail) }, tr("Edit")),
        h("button", { class: "btn sm danger", "aria-label": tr`Remove ${person.name}`, onclick: () => confirmBox(tr("Remove person"), tr`${person.name} is signed out at once and cannot sign in again.`, tr("Remove"), async () => {
          await adminRequest("DELETE", `/api/people/${encodeURIComponent(person.id)}`);
          if (person.id === S.state.person?.id) return location.reload();
          await refresh();
        }) }, tr("Remove"))))));
    note.textContent = !serverPassword
      ? tr("The server has no password of its own. If no administrator can sign in any more, set BC_PASSWORD and BC_PASSWORD_RESCUE=1 on the server and restart BillCraft.")
      : !serverPasswordWorks ? tr("The server password no longer works, because there is an administrator. If no administrator can sign in any more, set BC_PASSWORD_RESCUE=1 on the server and restart BillCraft.")
        : tr("Whoever knows the server password can add an administrator, because BC_PASSWORD_RESCUE is set. Remove that setting and restart BillCraft.");
    return people;
  };
  const note = h("p", { class: "muted small" });
  section.append(h("p", { class: "muted" }, tr("Each person signs in with their own name and password. Backups do not contain people.")),
    h("div", { class: "rows" }, Object.entries(ROLE_LABELS).map(([role, label]) => rowItem(label, ROLE_HINTS[role], null))),
    h("div", { class: "section-title", style: "margin-top:26px" }, tr("Who has access")), list, note);
  section.headActions = h("button", { class: "btn primary", onclick: () => personDialog(null, refresh) }, icon("plus"), tr("Add person"));
  refresh().catch((error) => { list.textContent = error.message; });
  return section;
}

// ---------- passkeys and codes ----------
// Browsers only offer passkeys on an address with HTTPS, or on localhost.
const passkeysWork = () => !!window.PublicKeyCredential && window.isSecureContext;
const toBytes = (text) => Uint8Array.from(atob(text.replace(/-/g, "+").replace(/_/g, "/")), (char) => char.charCodeAt(0));
const toText = (buffer) => btoa(String.fromCharCode(...new Uint8Array(buffer))).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
/** Asks the device, and says in plain words why it did not work. */
async function askDevice(method, publicKey) {
  try { return await navigator.credentials[method]({ publicKey }); }
  catch (error) {
    if (error.name === "InvalidStateError") throw new Error(tr("This device already has a passkey for you"));
    if (error.name === "NotAllowedError") throw new Error(tr("The device did not confirm. Try again"));
    throw new Error(tr("This browser cannot use a passkey here"));
  }
}
async function newPasskey(options) {
  const { response } = await askDevice("create", { ...options, challenge: toBytes(options.challenge), user: { ...options.user, id: toBytes(options.user.id) },
    excludeCredentials: (options.excludeCredentials || []).map((key) => ({ ...key, id: toBytes(key.id) })) });
  return { response, transports: response.getTransports?.() || [] };
}
async function signInWithPasskey(browser) {
  const send = async (path, body) => {
    const reply = await fetch(instancePath(path), { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) });
    const data = await reply.json().catch(() => null);
    if (!reply.ok) throw new Error(serverText(data?.error) || tr("Login Failed"));
    return data;
  };
  const { id, options } = await send("/api/login/passkey/start", {});
  const key = await askDevice("get", { ...options, challenge: toBytes(options.challenge) });
  const { authenticatorData, clientDataJSON, signature, userHandle } = key.response;
  await send("/api/login/passkey", { ...browser, id, answer: { id: toText(key.rawId), authenticatorData: toText(authenticatorData), clientDataJSON: toText(clientDataJSON),
    signature: toText(signature), userHandle: userHandle ? toText(userHandle) : null } });
}

const passwordInput = () => inp("", { type: "password", "aria-label": tr("Your password"), autocomplete: "current-password", maxlength: 1000 });
/** A change of the ways to sign in, which needs the password again. */
function confirmWithPassword(title, text, label, change) {
  const password = passwordInput();
  modal(title, [h("p", {}, text), field(tr("Your password"), password)], [{ label, class: "primary", onclick: () => change(password.value) }]);
  password.focus();
}

function passkeyDialog(saved) {
  const name = inp("", { maxlength: 100, "aria-label": tr("Name of the passkey"), placeholder: tr("For example: Laptop") }), password = passwordInput();
  modal(tr("Add a passkey"), [h("p", {}, tr("Your device asks for your fingerprint, face or PIN. The passkey then signs you in without a password on this address.")),
    field(tr("Name"), name, tr("Helps you to recognize it later.")), field(tr("Your password"), password)], [{ label: tr("Continue"), class: "primary", onclick: async () => {
    if (!name.value.trim()) throw new Error(tr("Enter a name"));
    const { id, options } = await api("POST", "/api/account/passkeys/start", { password: password.value });
    const { response, transports } = await newPasskey(options);
    await api("POST", "/api/account/passkeys", { id, name: name.value, answer: { id: "", transports,
      attestationObject: toText(response.attestationObject), clientDataJSON: toText(response.clientDataJSON) } });
    await saved();
    toast(tr("Passkey added"));
  } }]);
  name.focus();
}

function showRecoveryCodes(codes) {
  const text = codes.join("\n");
  const file = URL.createObjectURL(new Blob([tr`Recovery codes for BillCraft (${location.host})\n\n${text}\n`], { type: "text/plain" }));
  const kept = checkbox(tr("I saved these codes"));
  modal(tr("Your recovery codes"), [h("p", {}, tr("Each code signs you in once if you lose your phone: enter it instead of the code from the app. BillCraft does not show them again, and earlier ones no longer work.")),
    h("pre", { class: "recovery-codes" }, text), h("p", {}, h("a", { class: "btn sm", href: file, download: "billcraft-recovery-codes.txt" }, icon("download"), tr("Download"))), kept],
  [{ label: tr("Done"), class: "primary", confirm: kept.input, onclick: () => URL.revokeObjectURL(file) }], false, tr("Close"));
}

async function codesDialog(saved) {
  const { secret, image } = await api("POST", "/api/account/codes/start");
  const code = inp("", { "aria-label": tr("Code from the app"), inputmode: "numeric", autocomplete: "one-time-code", maxlength: 10, placeholder: "123456" }), password = passwordInput();
  modal(tr("Use codes from an app"), [h("p", {}, tr("Scan this with an authenticator app, such as the one of your phone or your password manager. BillCraft then asks for its code after your password.")),
    h("img", { class: "code-qr", src: image, alt: tr("QR code for the authenticator app") }),
    h("details", {}, h("summary", {}, tr("Enter the key by hand")), h("p", { class: "mono", style: "overflow-wrap:anywhere" }, secret.match(/.{1,4}/g).join(" "))),
    field(tr("Code from the app"), code), field(tr("Your password"), password)], [{ label: tr("Turn on"), class: "primary", onclick: async () => {
    const reply = await api("POST", "/api/account/codes", { password: password.value, secret, code: code.value });
    // First, because nothing shows them again.
    showRecoveryCodes(reply.recovery_codes);
    saved().catch(fail);
  } }]);
}

/** The passkeys and codes on a person's own page. */
function signInWays() {
  const passkeys = h("div", { class: "rows" }), codes = h("div", { class: "rows" });
  const load = async () => {
    // A change here can end sign-ins. Only the account page lists them.
    $(".sign-in-places")?.refresh().catch((error) => { if (!error.data?.needsSecondStep) fail(error); });
    const found = await api("GET", "/api/account/devices");
    const post = async (path, password) => { const reply = await api("POST", path, { password }); load().catch((error) => { if (!error.data?.needsSecondStep) fail(error); }); return reply; };
    // What is left after one of them is gone. Administrators never get by with the password alone.
    const admin = can("admin"), setUpAgain = tr("Administrators need a passkey or codes, so you then set one up again.");
    passkeys.replaceChildren(...found.passkeys.map((key) => rowItem(key.name, tr`${new URL(key.origin).host} · Added ${fmtTime(key.created_at)} · ${key.used_at ? tr`Last used ${fmtTime(key.used_at)}` : tr("Never used")}`,
      h("button", { class: "btn sm danger", "aria-label": tr`Remove ${key.name}`, onclick: () => confirmWithPassword(tr("Remove passkey"), tr`“${key.name}” no longer signs you in. Your other devices have to sign in again.${admin && !found.codes && found.passkeys.length === 1 ? ` ${setUpAgain}` : ""}`, tr("Remove"),
        (password) => post(`/api/account/passkeys/${encodeURIComponent(key.id)}/remove`, password)) }, tr("Remove")))),
    rowItem(tr("Add a passkey"), passkeysWork() ? tr("Sign in with your fingerprint, face or PIN instead of a password.") : tr("This needs an address with HTTPS and a browser with passkeys."),
      h("button", { class: "btn sm", disabled: !passkeysWork(), onclick: () => passkeyDialog(load) }, tr("Add passkey"))));
    codes.replaceChildren(...found.codes ? [
      rowItem(tr("Codes from an authenticator app"), tr("BillCraft asks for a code after your password. Passkeys need none."), h("button", { class: "btn sm danger", onclick: () => confirmWithPassword(tr("Turn off codes"), !admin ? tr("Your password alone signs you in again.") : found.passkeys.length ? tr("Then only your passkeys sign you in.") : setUpAgain, tr("Turn off"),
        (password) => post("/api/account/codes/remove", password)) }, tr("Turn off"))),
      rowItem(tr("Recovery codes"), tr`${found.recovery_codes} left. Each works once if you lose your phone.`, h("button", { class: "btn sm", onclick: () => confirmWithPassword(tr("New recovery codes"), tr("The earlier ones stop working."), tr("Create"),
        async (password) => showRecoveryCodes((await post("/api/account/recovery-codes", password)).recovery_codes)) }, tr("New codes"))),
    ] : [rowItem(tr("Codes from an authenticator app"), !admin ? tr("Off. Your password alone signs you in.") : tr("Off. Only your passkeys sign you in. Turn codes on too, so that you can still sign in if you lose them."), h("button", { class: "btn sm", onclick: () => codesDialog(load).catch(fail) }, tr("Set up")))]);
  };
  queueMicrotask(() => load().catch(fail));
  return [h("section", { class: "settings-section", style: "margin-top:24px" }, h("div", { class: "section-title" }, icon("key"), tr("Passkeys")), passkeys),
    h("section", { class: "settings-section", style: "margin-top:24px" }, h("div", { class: "section-title" }, icon("key"), tr("Second step after the password")), codes)];
}

/** Where the person is signed in. They can sign out their other devices from here. */
function signInPlaces() {
  const list = h("div", { class: "rows", "aria-live": "polite" });
  const others = h("button", { class: "btn sm danger", hidden: true, onclick: () => confirmBox(tr("Sign out all other devices"), tr("You stay signed in here. Everywhere else, you have to sign in again."), tr("Sign out"), () => end("/api/account/sign-ins")) }, tr("Sign out all other devices"));
  const load = async () => {
    const found = await api("GET", "/api/account/sign-ins");
    others.hidden = found.length < 2;
    list.replaceChildren(...found.map((place) => {
      const browser = place.browser === "BillCraft" ? tr("BillCraft app") : place.browser || tr("Unknown browser");
      const name = place.system ? tr`${browser} on ${place.system}` : browser;
      const facts = tr`Signed in ${fmtTime(place.created_at)} · Last used ${fmtTime(place.used_at)}`;
      return rowItem(name, place.stay ? facts : tr`${facts} · Until the browser closes`, place.current ? h("span", { class: "badge green" }, tr("This device"))
        : h("button", { class: "btn sm danger", "aria-label": tr`Sign out ${name}`, onclick: (event) => { event.target.disabled = true; end(`/api/account/sign-ins/${encodeURIComponent(place.id)}`).catch(fail); } }, tr("Sign out")));
    }));
  };
  const end = async (path) => { try { await api("DELETE", path); toast(tr("Signed out")); } finally { await load(); } };
  const section = h("section", { class: "settings-section sign-in-places", style: "margin-top:24px" }, h("div", { class: "section-title" }, icon("key"), tr("Signed-in devices"), h("span", { class: "spacer" }), others), list);
  // `signInWays` on the same page loads it, and again after each change.
  section.refresh = load;
  return section;
}

/** The settings that an editor can get a right to. The first level is what every editor has. */
const PERSON_RIGHTS = [
  { label: tr("Tags"), hint: tr("Change: create, rename and delete"), name: "tags", levels: [tr("Read"), tr("Change")] },
  { label: tr("Tagging rules"), name: "rules", levels: [tr("Read"), tr("Change")] },
  { label: tr("ERP mappings and sync"), hint: tr("Change: also send existing invoices and decide about ERP vendors"), name: "mappings", levels: [tr("No access"), tr("Read"), tr("Change")] },
  { label: tr("Organizations"), hint: tr("Change: their settings, and add new ones"), name: "organizations", levels: [tr("No access"), tr("Read"), tr("Change")] },
  { label: tr("Integrations"), hint: tr("Change: also their sign-in data, and signing in to websites"), name: "integrations", levels: [tr("No access"), tr("Read"), tr("Change")] },
  { label: tr("Plugins"), hint: tr("Change: install, update and delete. Approve: also set up data providers and text recognition with their keys, and let plugins send data"), name: "plugins", highest: "approve", levels: [tr("No access"), tr("Read"), tr("Change"), tr("Change + approve")] },
];
// The right of each level, counted from the highest. Every level below them has none.
const rightLevels = ({ highest }) => highest === "approve" ? ["approve", "change", "read"] : ["change", "read"];
const personRight = (right, rights = []) => {
  const given = rightLevels(right).findIndex((level) => rights.includes(`${right.name}:${level}`));
  return given < 0 ? 0 : right.levels.length - 1 - given;
};
const rightPills = (rights) => {
  const given = PERSON_RIGHTS.map((right) => [right, personRight(right, rights)]).filter(([, level]) => level);
  return given.length ? h("div", { class: "row", style: "flex-wrap:wrap;gap:5px;margin-top:7px" }, given.map(([right, level]) => h("span", { class: "pill" }, `${right.label}: ${right.levels[level]}`))) : null;
};

function personDialog(person, saved) {
  const name = inp(person?.name, { maxlength: 100, "aria-label": tr("Name"), autocomplete: "off" });
  const password = inp("", { type: "password", "aria-label": tr("Password"), autocomplete: "new-password", maxlength: 1000 });
  const all = checkbox(tr("All organizations, including new ones"), person ? person.all_organizations : S.orgs.length === 1);
  const orgs = S.orgs.map((org) => [org.id, checkbox(org.name, person?.organizations.includes(org.id))]);
  const hint = h("div", { class: "hint" });
  const role = sel(person?.role || "editor", Object.entries(ROLE_LABELS), { "aria-label": tr("Role"), onchange: () => update() });
  const access = field(tr("Organizations"), h("div", { style: "display:grid;gap:6px" }, all, orgs.map(([, option]) => option)));
  const rights = PERSON_RIGHTS.map((right) => ({ ...right, select: sel(String(personRight(right, person?.rights)), right.levels.map((label, level) => [String(level), label]), { "aria-label": right.label }) }));
  const settings = h("div", {}, h("div", { class: "section-title" }, tr("Settings this person may change")),
    h("div", { class: "rows key-permissions" }, rights.map((right) => rowItem(right.label, right.hint, right.select))),
    h("p", { class: "muted small" }, tr("Only for administrators: people, server settings, backups, export destinations and ERP connections.")),
    h("p", { class: "muted small" }, tr("The keys of this person never get more than this.")));
  const update = () => {
    hint.textContent = ROLE_HINTS[role.value];
    access.hidden = role.value === "admin";
    settings.hidden = role.value !== "editor";
    for (const [, option] of orgs) option.hidden = all.input.checked;
  };
  all.input.addEventListener("change", update);
  update();
  modal(person ? tr`Edit ${person.name}` : tr("Add person"), [h("div", { class: "key-columns" }, h("div", {}, field(tr("Name"), name, tr("They sign in with it.")), field(tr("Role"), h("div", {}, role, hint)), access,
    field(person ? tr("New password") : tr("Password"), secretField(password), person ? tr("Leave it empty to keep the current one. A new one signs the person out everywhere.") : tr("At least 10 characters. They can change it under their account."))), settings)],
  [{ label: person ? tr("Save") : tr("Add"), class: "primary", onclick: async () => {
    const organizations = orgs.filter(([, option]) => option.input.checked).map(([id]) => id);
    if (role.value !== "admin" && !all.input.checked && !organizations.length) throw new Error(tr("Choose at least one organization"));
    if (!person && !password.value) throw new Error(tr("Enter a password"));
    const input = { name: name.value, role: role.value, all_organizations: all.input.checked, organizations: all.input.checked ? [] : organizations, password: password.value || null,
      rights: role.value !== "editor" ? [] : rights.filter(({ select }) => select.value !== "0").map((right) => `${right.name}:${rightLevels(right)[right.levels.length - 1 - Number(right.select.value)]}`) };
    await adminRequest(person ? "PATCH" : "POST", person ? `/api/people/${encodeURIComponent(person.id)}` : "/api/people", input);
    account.people = true;
    if (person && person.id === S.state.person?.id) { await reload(); render(); }
    else await saved();
    toast(person ? tr("Saved") : tr`${name.value.trim()} can sign in now`);
  } }], true);
}

/** The outgoing mail server. Every organization uses the same one. */
function mailServerForm(smtp) {
  const host = inp(smtp.host, { placeholder: "smtp.example.com", "aria-label": tr("Mail server") });
  const port = inp(smtp.port || "", { type: "number", placeholder: "465", "aria-label": tr("Port") });
  const user = inp(smtp.username, { autocomplete: "off", "aria-label": tr("Username") });
  const pass = inp(smtp.password || "", { type: "password", autocomplete: "new-password", "aria-label": tr("Password") });
  const from = inp(smtp.from, { placeholder: "invoices@example.com", "aria-label": tr("From address") });
  const security = sel(smtp.security || "tls", [["tls", tr`TLS (port ${465})`], ["starttls", tr`STARTTLS (port ${587})`], ["none", tr("None")]], { "aria-label": tr("Security") });
  return {
    host, rows: [rowItem(tr("Server"), tr("Needed for Email export destinations and email notifications."), host), rowItem(tr("Port"), null, port), rowItem(tr("Username"), null, user), rowItem(tr("Password"), null, secretField(pass)), rowItem(tr("From address"), null, from), rowItem(tr("Security"), null, security)],
    values: () => ({ host: host.value.trim(), port: Number(port.value) || 0, username: user.value, password: pass.value, from: from.value, security: security.value }),
  };
}

function serverSettings() {
  const s = S.settings;
  const mcpOn = h("input", { type: "checkbox", role: "switch", checked: !!s.mcp_enabled, "aria-label": tr("Enable MCP server") });
  const mcpKey = S.state.person ? "YOUR_KEY" : s.mcp?.token;
  const mcpUrl = s.mcp?.running ? new URL(instancePath("/mcp"), location.href).href : "";
  const schedOn = h("input", { type: "checkbox", role: "switch", checked: s.schedule.enabled, "aria-label": tr("Collect automatically") });
  const every = h("input", { type: "number", min: 1, max: 168, value: s.schedule.every_hours });
  const mode = sel(s.schedule.mode, [["smart", tr("Run all (skip ones that collected today)")], ["ready", tr("Only ready ones (never wait for a sign-in)")], ["force", tr("Every integration")]]);
  const updatesOn = h("input", { type: "checkbox", role: "switch", checked: s.check_for_updates !== false, "aria-label": tr("Check for new versions") });
  const programsOn = h("input", { type: "checkbox", role: "switch", checked: !!s.programs_manage_settings, "aria-label": tr("Programs may read and change settings") });
  const mail = mailServerForm(s.smtp);
  const values = () => ({ check_for_updates: updatesOn.checked, programs_manage_settings: programsOn.checked, mcp_enabled: mcpOn.checked, schedule: { enabled: schedOn.checked, every_hours: Math.max(1, Number(every.value) || 24), mode: mode.value }, smtp: mail.values() });
  const saved = values();
  const changes = () => {
    const found = changesOf(saved, values());
    // A new password is for the server that this page shows, even if another page changed it.
    if (found.smtp && "password" in found.smtp) { const { host, port, security, username } = mail.values(); Object.assign(found.smtp, { host, port, security, username }); }
    return found;
  };
  const save = async () => { await api("PUT", "/api/settings", changes()); toast(tr("Settings saved")); await reload("settings", "state"); render(); };
  const mailTest = h("div");
  const content = h("div", { class: "content", style: "max-width:820px" },
    h("div", { class: "section-title" }, icon("radar"), tr("Automatic collecting")),
    h("div", { class: "rows" },
      rowItem(tr("Collect automatically"), tr("Keeps collecting for all organizations while this server runs, also when nobody has the page open."), schedOn),
      rowItem(tr("Every (hours)"), null, every), rowItem(tr("Mode"), tr("Website integrations without a saved password are skipped until you sign in once in the Collect view."), mode)),
    h("div", { class: "section-title" }, icon("mail"), tr("Outgoing email (SMTP)")),
    h("div", { class: "rows" }, mail.rows), mailTest,
    h("div", { class: "section-title" }, icon("code"), tr("Plugin development (MCP)")),
    h("div", { class: "rows" },
      rowItem(tr("Enable MCP server"), tr("Allow MCP clients to edit vendor plugins, run integrations, and control live signed-in browsers through /mcp on this web server. Off by default. Save to enable or disable access."), mcpOn),
      rowItem(tr("Status"), null, h("span", { class: "badge " + (s.mcp?.running ? "green" : "") }, s.mcp?.running ? tr("Running") : tr("Stopped"))),
      s.mcp?.running ? rowItem(tr("MCP URL"), tr("Use Streamable HTTP in your MCP client. Remote connections should use HTTPS or a private tunnel."), inp(mcpUrl, { readonly: true })) : null,
      s.mcp?.running && S.state.person ? rowItem(tr("Key"), trParts`Use your own key with the permission “Plugin development (MCP)”. Create one under ${h("a", { href: "#/account" }, tr("Your account"))}.`) : null,
      s.mcp?.token ? rowItem(S.state.person ? tr("Shared token") : tr("Bearer token"), S.state.person ? tr("From an earlier version, or from before people signed in here. It belongs to nobody, and no permission limits it. Remove it once your programs use keys.") : tr("Treat this token like a password. It grants access to plugins, runs, and signed-in browser pages."),
        h("div", { class: "row" }, h("input", { type: "password", value: s.mcp.token, readonly: true, "aria-label": tr("Bearer token"), onclick: (event) => event.target.select() }),
          S.state.person ? h("button", { class: "btn sm danger", onclick: () => confirmBox(tr("Remove shared token"), tr("Programs that use it lose access at once."), tr("Remove"), async () => { await api("DELETE", "/api/settings/mcp-token"); await reload("settings"); render(); }) }, tr("Remove")) : null)) : null,
      s.mcp?.running ? h("div", { class: "rowi rowi-stacked" },
        h("div", { class: "t" }, h("label", { for: "mcp-client-config" }, tr("Client configuration")),
          h("div", { class: "d", id: "mcp-client-config-hint" }, tr("Copy into a client that supports mcpServers with HTTP headers."))),
        h("textarea", { id: "mcp-client-config", class: "mono", "aria-describedby": "mcp-client-config-hint", readonly: true, rows: 8, value: JSON.stringify({ mcpServers: { "billcraft-plugins": { url: mcpUrl, headers: { Authorization: `Bearer ${mcpKey}` } } } }, null, 2), onclick: (event) => event.target.select() })) : null),
    h("div", { class: "section-title" }, icon("server"), tr("About this server")),
    h("div", { class: "rows" },
      rowItem(tr("Browser for website integrations"), S.state.browserFound ? tr("Found") : tr("Not found: install Chromium or set CHROME_PATH (the Docker image includes it)"), h("span", { class: "badge " + (S.state.browserFound ? "green" : "red") }, S.state.browserFound ? tr("Ready") : tr("Missing"))),
      rowItem(tr("PDF text for tagging rules"), pdfTextSummary(), h("span", { class: "badge " + (S.state.pdfTools ? "green" : "amber") }, S.state.pdfTools ? tr("Ready") : tr("Missing"))),
      rowItem(tr("Sign-in"), S.state.passwordProtected ? tr("People sign in with their own name") : tr("Not protected: set BC_PASSWORD before putting this on the internet"), h("span", { class: "badge " + (S.state.passwordProtected ? "green" : "amber") }, S.state.passwordProtected ? tr("On") : tr("Off"))),
      credentialStorageRow(S.state.credentialStorage),
      versionRow(S.state.version, S.state.newerRelease),
      rowItem(tr("Check for new versions"), tr("Looks on GitHub once a day and tells you about a new stable version. BillCraft never installs it by itself."), updatesOn)),
    h("div", { class: "section-title" }, icon("key"), tr("Programs and AI assistants")),
    h("div", { class: "rows" }, rowItem(tr("Programs may read and change settings"), tr("Off: no key can manage settings such as tags and tagging rules, whatever its own permissions say. Daily work on invoices goes on."), programsOn)),
    apiCredentialsSettings());
  content.headActions = saveBar(content, {
    save, changed: () => !isEmpty(changes()), testLabel: tr("Test mail server"), kept: keptTest("mail", s.smtp), tested: () => mail.values().host, testable: () => !!mail.values().host,
    connection: () => (mail.values().host ? changes().smtp : null),
    test: async () => { await api("POST", "/api/settings/mail-test", changes().smtp || {}); return tr("The mail server works."); },
  });
  mailTest.append(content.headActions.testRow);
  return content;
}
// The desktop app shows this in its own bar, for its own version.
function newerReleaseNotice(release) {
  return release && !release.desktop
    ? h("button", { class: "btn sm", style: "margin:0 10px 8px;width:calc(100% - 20px)", onclick: () => newerReleaseDialog(release) }, tr`Version ${release.version} available`) : null;
}
// Replaces only the notice, so nothing that a person is editing is drawn again.
function showNewerRelease() {
  const place = $(".side-release"), notice = newerReleaseNotice(S.state?.newerRelease);
  if (place && place.textContent !== (notice?.textContent || "")) place.replaceChildren(...(notice ? [notice] : []));
}
function newerReleaseDialog(release) {
  const link = (href, label, className) => h("a", { class: `btn ${className}`, href, target: "_blank", rel: "noopener noreferrer" }, label);
  modal(tr`BillCraft ${release.version} is available`, [
    h("p", { style: "white-space:pre-wrap;max-height:50vh;overflow:auto" }, release.notes || tr("This release has no notes.")),
    h("p", { class: "muted small" }, release.desktop ? tr("Close BillCraft before you replace it with the new version.") : tr("If BillCraft runs in Docker, update it the same way you installed it.")),
    h("div", { class: "row" }, release.download ? link(release.download, tr("Download"), "primary") : null, link(release.page, tr("Open on GitHub"), "")),
  ], []);
}
function versionRow(version, release) {
  return rowItem(tr("Version"), release ? tr`Version ${release.version} is available.` : null,
    h("span", { class: "row" }, h("span", { class: "muted" }, version), release ? h("button", { class: "btn sm", onclick: () => newerReleaseDialog(release) }, tr("What’s new")) : null));
}
function credentialStorageRow(storage) {
  if (!storage) return null;
  const [text, label, color] = {
    encrypted: [storage.source === "keychain" ? tr("Encrypted. The key is in the system keychain.") : tr("Encrypted with the key from BC_SECRET_KEY_FILE."), tr("Encrypted"), "green"],
    locked: [tr`BillCraft cannot save credentials, or read encrypted ones, without its encryption key. ${serverText(storage.problem) || ""} Provide the key and restart BillCraft.`, tr("Locked"), "red"],
    unencrypted: [tr`Not encrypted. ${serverText(storage.problem) || ""} To encrypt them, set BC_SECRET_KEY_FILE as described in the setup guide.`, tr("Not encrypted"), "amber"],
  }[storage.status];
  const unreadable = storage.unreadable.length && storage.status !== "locked"
    ? h("div", { class: "d" }, tr("Encrypted with a key that BillCraft does not have. Enter them again, or add the earlier key:"),
      h("ul", {}, storage.unreadable.map((name) => h("li", {}, name)))) : null;
  return h("div", { class: "rowi" }, h("div", { class: "t" }, tr("Saved credentials"), h("div", { class: "d" }, text.replace(/ {2,}/g, " ")), unreadable),
    h("span", { class: "badge " + color }, label));
}

// ---------- plugins ----------
const pluginCatalogs = new Map();
// Updates the available plugins in the current view when a catalog request settles.
let drawPluginCatalogs = null;
const isInvoiceCollector = (p) => p.collector ?? ((p.kind ?? p.definition?.kind ?? "invoice-collector") === "invoice-collector");
const catalogIsCollector = (p) => (p.kind ?? (p.file.startsWith("plugins-v2/") ? "" : "invoice-collector")) === "invoice-collector";
const isExporter = (p) => (p.kind ?? p.definition?.kind) === "exporter";
const PLUGIN_TYPES = { collector: tr("Collectors"), provider: tr("Data providers"), erp: "ERP", ocr: tr("Text recognition"), exporter: tr("Exporters") };
const ocrState = (settings, id) => settings.plugin !== id || !settings.enabled ? [tr("Off"), ""]
  : settings.problem || (settings.local_problem && settings.plugins?.[id]?.local) ? [tr("Needs attention"), "warn"] : settings.approval_required ? [tr("Needs approval"), "warn"] : settings.key_configured ? [tr("On"), "on"] : [tr("Key missing"), "warn"];

function pluginType(p, collector) {
  if (isExporter(p)) return "exporter";
  if (collector(p)) return "collector";
  const kind = p.kind ?? p.definition?.kind;
  return kind === "financial-integration" ? "erp" : kind === "ocr-provider" ? "ocr" : "provider";
}
const PLUGIN_NAMES = { collector: tr("Invoice collector"), provider: tr("Data provider"), erp: "ERP", ocr: tr("Text recognition"), exporter: tr("Exporter") };
function pluginKindLabel(kind) {
  switch (kind ?? "invoice-collector") {
    case "invoice-collector": return tr("Invoice collector");
    case "supplier-data-provider": return tr("Data provider");
    case "financial-integration": return "ERP";
    case "ocr-provider": return tr("Text recognition");
    case "exporter": return tr("Exporter");
    default: return kind;
  }
}
// BillCraft never runs a plugin that an included one replaces, so updating it is pointless.
const pluginCheckable = (p) => !p.replaced && managesPlugin(p) && !!(p.source_file || (p.source_url && p.source_url !== "demo"));
/** Whether the person may update and delete a plugin. What somebody wrote or edited is for administrators, like the server says. */
const managesPlugin = (p) => can("admin") || may("plugins:change") && !!p.managed;
/** Whether the person may set up a plugin and approve what it sends. The ERP connection is for administrators. */
const setsUpPlugin = (type) => can("admin") || type !== "erp" && may("plugins:approve");
let pluginUpdateCheck = null;

function exporterAccess(capability, fields) {
  const name = (key) => fields.find((field) => field.key === key)?.label || key;
  if (capability?.kind === "folder") return h("div", {}, tr`Writes PDF files under ${name(capability.directory)}`);
  if (capability?.kind === "mail") return h("div", {}, tr`Uses the server’s outgoing mail profile to send to ${name(capability.recipient)}`);
  if (capability?.kind === "http") {
    return h("ul", {}, Object.values(capability.endpoints).map((endpoint) =>
      h("li", {}, `${endpoint.method} ${endpoint.url || name(endpoint.urlField)}${endpoint.responseIdFrom ? "/{response ID}" : ""}${endpoint.suffix || ""}`)));
  }
  return null;
}

// Each request as its name and destination.
function supplierRequests(capability) {
  if (capability?.kind === "https_endpoints") return capability.endpoints.map((endpoint) => [endpoint.name, `${endpoint.method} ${endpoint.url} · ${endpoint.content_type}`]);
  if (capability?.kind === "https") return [[tr("Lookup"), `POST ${capability.lookup}`], ...(capability.reconcile ? [[tr("Charge status"), `POST ${capability.reconcile}`]] : [])];
  return [];
}
function supplierDestinations(capability) {
  const requests = supplierRequests(capability);
  return requests.length ? h("ul", {}, requests.map(([name, destination]) => h("li", {}, `${name} · ${destination}`))) : null;
}

async function checkAllPluginUpdates() {
  if (pluginUpdateCheck?.running || pluginUpdating?.running) return;
  // Another organization can be selected meanwhile, and its plugins can have the same IDs.
  const org = currentOrg, here = S.orgs.find((known) => known.id === org);
  const plugins = S.plugins.filter(pluginCheckable).map((plugin) => ({ ...plugin, organization: here }));
  const others = S.ui.pluginUpdatesHere ? [] : S.orgs.filter((other) => other.id !== org);
  if (!plugins.length && !others.length) return;
  const status = pluginUpdateCheck = { org: others.length ? null : org, running: true, completed: 0, total: plugins.length, updates: 0, current: 0, unchecked: 0, blocked: [], errors: [] };
  renderInPlace();
  const count = (plugin, update, blocked) => {
    if (update) status.updates++;
    else if (!blocked) status.current++;
    if (blocked) status.blocked.push({ id: plugin.id, organization: plugin.organization, message: `${name(plugin)}: ${blockedUpdate(blocked)}` });
  };
  const name = (plugin) => plugin.organization?.id === org ? plugin.name : tr`${plugin.name} in ${plugin.organization.name}`;
  try {
    for (const other of others) {
      try {
        const found = await api("GET", "/api/plugins", undefined, other.id);
        plugins.push(...found.filter(pluginCheckable).map((plugin) => ({ ...plugin, organization: other })));
      } catch (error) { status.errors.push(`${other.name}: ${error.message || String(error)}`); }
    }
    status.total = plugins.length;
    const indexedSource = S.pluginSources.find((source) => source.source_type === "index");
    // The catalog is refreshed once, and then says which updates each organization needs.
    const catalogs = new Map();
    const indexedCatalog = (id) => {
      if (!catalogs.has(id)) catalogs.set(id, api("GET", `/api/plugins/catalog?source=${encodeURIComponent(indexedSource.id)}${catalogs.size ? "" : "&refresh=true"}`, undefined, id)
        .then((catalog) => {
          status.catalogWarning ||= catalog.warning;
          if (id === org) pluginCatalogs.set(indexedSource.id, catalog);
          return catalog;
        }, (error) => ({ error })));
      return catalogs.get(id);
    };
    for (const plugin of plugins) {
      const of = plugin.organization?.id ?? org;
      try {
        if (indexedSource && plugin.source_category === indexedSource.id) {
          const indexedResult = await indexedCatalog(of);
          if (indexedResult.error) throw indexedResult.error;
          if (indexedResult.warning) status.unchecked++;
          else count(plugin, indexedResult.updates[plugin.id], indexedResult.blocked_updates?.[plugin.id]);
          continue;
        }
        const result = await api("POST", pluginPath(plugin) + "/check", undefined, of);
        count(plugin, result.latest_version, result.blocked_update);
      } catch (error) {
        status.errors.push(`${name(plugin)}: ${error.message || String(error)}`);
      } finally {
        status.completed++;
        renderInPlace();
      }
    }
    await reload("plugins", "state");
    await loadPendingPlugins().catch(fail);
  } finally {
    status.running = false;
    renderInPlace();
  }
}
const pluginPath = (p) => `/api/plugins/${encodeURIComponent(p.id)}`;
const blockedUpdate = (blocked) => tr`Version ${displayVersion(blocked.version)} requires BillCraft ${blocked.minimum} or later`;
const displayVersion = (version) => version.startsWith("sha256:") ? version.slice(7, 19) : version;

async function refreshPlugins(message) {
  await reload("plugins", "state", "destinations");
  await loadPendingPlugins({ changed: true }).catch(fail);
  renderInPlace();
  toast(message);
}

// Updates of the installed plugins, and the approvals that earlier updates wait for in any organization.
let pendingPlugins = null, pendingRequest = 0, pendingOldest = 0, pendingLoaded = 0, pendingFetched = 0;
let drawPendingPlugins = null;
let pluginBadgeNode = null;
function pluginBadge() {
  // The settings are drawn again every few seconds, and the menu needs no newer count than this.
  if (may("plugins:read") && Date.now() - pendingLoaded > 60000) {
    const fetch = Date.now() - pendingFetched > 3600000;
    if (fetch) pendingFetched = Date.now();
    // A newer catalog can take long, so the saved one comes first.
    loadPendingPlugins().then(() => fetch ? loadPendingPlugins({ fetch: true }) : null).catch(() => {});
  }
  pluginBadgeNode ??= h("span", { class: "badge" });
  drawPluginBadge();
  return pluginBadgeNode;
}
const ofCurrentOrg = (entry) => entry.organization.id === currentOrg;
// The page shows the updates of all organizations in which the person may manage plugins, unless the person chose only
// the selected one.
const updateInScope = (entry) => !S.ui.pluginUpdatesHere || ofCurrentOrg(entry);
// Organizations often have the same plugin. One row installs the same update in all of them, except where it replaces edits.
function groupUpdates(updates) {
  const groups = new Map();
  for (const update of updates) {
    const key = JSON.stringify([update.id, update.name, update.source, update.installed, update.version, update.sha256, update.edited ? update.organization.id : ""]);
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key).push(update);
  }
  return [...groups.values()].sort(([a], [b]) => a.name.localeCompare(b.name));
}
const organizationNames = (entries) => entries.map((entry) => entry.organization.name).join(", ");
function drawPluginBadge() {
  if (!pluginBadgeNode) return;
  const count = (pendingPlugins ? groupUpdates(pendingPlugins.updates.filter(updateInScope)).length : 0) + (pendingPlugins?.steps.length ?? 0);
  pluginBadgeNode.textContent = count || "";
  pluginBadgeNode.hidden = !count;
  pluginBadgeNode.title = count ? tr("Plugin updates, and approvals that updates wait for") : "";
}
// An answer counts unless a later one is shown already or something `changed` after its request.
async function loadPendingPlugins({ fetch = false, changed = false } = {}) {
  const request = ++pendingRequest;
  if (changed) pendingOldest = request;
  pendingLoaded = Date.now();
  const pending = await api("GET", `/api/plugins/pending${fetch ? "?fetch=true" : ""}`);
  if (request < pendingOldest) return;
  pendingOldest = request;
  pendingPlugins = pending;
  drawPluginBadge();
  drawPendingPlugins?.();
}

// Installs updates one after the other. The server checks that each is still the one that was listed.
let pluginUpdating = null;
// Another page can have a form that is not saved yet, so only this one is drawn again.
function drawPluginsPage() {
  if (["plugins", "provider-plugins", "exporter-plugins"].includes(parts()[1])) renderInPlace();
}
// `reviewed` has the differences that the person saw for the first of them.
async function updatePlugins(updates, reviewed) {
  if (pluginUpdating?.running || pluginUpdateCheck?.running) return;
  const run = pluginUpdating = { running: true, completed: 0, total: updates.length, updated: [], errors: [] };
  drawPluginsPage();
  const several = new Set(pendingPlugins?.updates.map((update) => update.organization.id)).size > 1;
  for (const update of updates) {
    const name = several ? tr`${update.name} in ${update.organization.name}` : update.name;
    try {
      const selection = update.sha256 ? `&version=${encodeURIComponent(update.version)}&sha256=${encodeURIComponent(update.sha256)}` : "";
      const path = `/api/plugins/${encodeURIComponent(update.id)}`;
      const preview = await api("GET", `${path}/preview?operation=update${selection}`, undefined, update.organization.id);
      if (preview.edited) throw new Error(tr("Somebody edited this plugin. Review the update first."));
      if (preview.version !== update.version || (reviewed !== undefined && preview.diff !== reviewed)) throw new Error(tr("The available version changed. Check for updates again."));
      await api("POST", `${path}/update`, { version: preview.version, token: preview.token }, update.organization.id);
      run.updated.push(name);
    } catch (error) { run.errors.push({ id: update.id, organization: update.organization.id, message: `${name}: ${error.message || String(error)}` }); }
    run.completed++;
    drawPendingPlugins?.();
  }
  try {
    await reload("plugins", "state", "destinations");
    await loadPendingPlugins({ changed: true });
  } catch (error) { fail(error); } finally {
    run.running = false;
    // Its numbers are from before the updates.
    pluginUpdateCheck = null;
    drawPluginsPage();
  }
  if (run.updated.length) toast(run.updated.length === 1 ? tr`${run.updated[0]} updated` : tr`${run.updated.length} plugins updated`);
}

function updateEffect(updates) {
  const used = updates.filter((update) => update.kind);
  if (!used.length) return null;
  if (used[0].kind === "exporter") {
    const count = used.reduce((sum, update) => sum + update.destinations.length, 0);
    return trn(count, "If it needs new access, confirm {0} destination again", "If it needs new access, confirm {0} destinations again", count);
  }
  if (!may("plugins:approve")) return used.length < updates.length ? tr`Pauses in ${organizationNames(used)} until somebody with that right approves it again` : tr("Pauses until somebody with that right approves it again");
  return used.length < updates.length ? tr`Pauses in ${organizationNames(used)} until you approve it again` : tr("Pauses until you approve it again");
}

// Opens something that belongs to one organization, which may not be the selected one.
async function inOrganization(organization, open) {
  if (organization.id !== currentOrg) {
    await switchOrg(organization.id, false);
    toast(tr`Switched to ${organization.name}`);
  }
  renderInPlace();
  await open();
}
// The change is done, so its dialog does not wait for the page.
function finishedStep(message) {
  toast(message);
  Promise.all([reload("state"), loadPendingPlugins({ changed: true })]).then(drawPluginsPage).catch(fail);
}
async function erpStep(step) {
  const overview = await api("GET", "/api/erp-connection", undefined, step.organization.id);
  const connection = erpConnectionOf(overview, step.package);
  const adapter = overview.adapters.find((a) => a.id === step.package);
  return { connection, adapter };
}
async function approveErp(step) {
  const { connection, adapter } = await erpStep(step);
  if (connection?.status !== "approval_required" || !adapter) return finishedStep(tr("This connection no longer waits for an approval"));
  modal(tr`Approve ${step.name} ${displayVersion(step.version)}`, [
    h("p", {}, `${connection.copies ? tr`${step.organization.name} uses ${step.name} for copies.` : tr`${step.organization.name} uses ${step.name}.`} ${tr("After the update, BillCraft sends nothing to it until you approve the requests of the new version.")}${connection.unattended ? ` ${tr("Then it also sends the accepted invoices that wait.")}` : ""}`),
    setupRequests(erpRequests(adapter, connection.origin)),
  ], [{ label: tr("Approve and turn on"), class: "primary", onclick: async () => {
    await api("PUT", "/api/erp-connection/enabled", { enabled: true, revision: connection.revision, package_revision: adapter.package_revision, copies: connection.copies, turns_off: null }, step.organization.id);
    finishedStep(tr`${step.name} is on for ${step.organization.name}`);
  } }], true);
}
async function turnOffStep(step) {
  const path = `/api/supplier-providers/${encodeURIComponent(step.id)}`;
  const { connection } = step.kind === "erp" ? await erpStep(step) : {};
  if (step.kind === "erp" && connection?.status !== "approval_required") return finishedStep(tr("This connection no longer waits for an approval"));
  const effect = connection?.copies ? tr("Invoices that wait to be copied there are then not sent, and automatic sending stays off until you turn it on again.") : tr("You can turn it on again in its settings.");
  confirmBox(tr`Turn off ${step.name}`, tr`Turn off ${step.name} for ${step.organization.name}? ${effect}`, tr("Turn off"), async () => {
    // The server refuses an outdated revision, for example if somebody approved the connection meanwhile.
    if (connection) await api("PUT", "/api/erp-connection/enabled", { enabled: false, revision: connection.revision }, step.organization.id);
    else await api("PUT", path, { enabled: false }, step.organization.id);
    finishedStep(tr`${step.name} is off for ${step.organization.name}`);
  });
}
/** An exporter asks in the settings of its destination, which are for administrators. */
const finishesStep = (step) => can("admin") || step.kind !== "exporter" && may("plugins:approve");
function stepActions(step) {
  const setup = () => inOrganization(step.organization, () => { location.hash = pluginSetupPath(step.id); });
  if (!finishesStep(step)) return [];
  switch (step.kind) {
    case "erp": return [can("admin") ? pluginButton(tr("Turn off"), () => turnOffStep(step)) : null, pluginButton(tr("Approve and turn on"), () => approveErp(step), "primary")];
    case "provider": return [pluginButton(tr("Turn off"), () => turnOffStep(step)), pluginButton(tr("Review and turn on"), setup, "primary")];
    case "exporter": return [pluginButton(tr("Confirm access"), () => inOrganization(step.organization, () => {
      const destination = S.destinations.find((d) => d.id === step.destination.id);
      if (destination) return editDestination(destination);
      return finishedStep(tr("This destination no longer exists"));
    }), "primary")];
    default: return [pluginButton(tr("Review"), setup, "primary")];
  }
}

// The updates and the steps that they leave, above the installed plugins.
function pendingSections(shows) {
  if (!pendingPlugins) return [];
  const installed = (id) => S.plugins.find((p) => p.id === id);
  const steps = pendingPlugins.steps.filter((step) => shows((ofCurrentOrg(step) && installed(step.id)) || step));
  // The kind and the name decide what the page shows, also for plugins of other organizations.
  const shown = (entry) => shows((ofCurrentOrg(entry) && installed(entry.id)) || { ...entry, kind: entry.plugin_kind });
  const listed = (entries) => entries.filter((entry) => updateInScope(entry) && shown(entry));
  const everywhere = new Set([...pendingPlugins.updates, ...pendingPlugins.blocked].filter(shown).map((entry) => entry.organization.id));
  // A choice stays visible while it limits the list and the check.
  const choice = S.orgs.length > 1 && (!!S.ui.pluginUpdatesHere || [...everywhere].some((id) => id !== currentOrg));
  const all = listed(pendingPlugins.updates), updates = groupUpdates(all);
  const blocked = [...new Map(listed(pendingPlugins.blocked).map((entry) => [`${entry.name}: ${blockedUpdate(entry)}`, entry])).keys()];
  const running = !!pluginUpdating?.running;
  const busy = running || !!pluginUpdateCheck?.running;
  const heading = (title, count, note, action) => h("div", { class: "row plugin-pending-head" }, h("h2", {}, title), h("span", { class: "badge" }, String(count)), h("span", { class: "muted small" }, note), h("span", { class: "spacer" }), action);
  const row = (plugin, name, details, note, actions) => h("div", { class: "rowi plugin-row" }, avatar(name, "avatar", plugin?.homepage),
    h("div", { class: "t" }, h("b", {}, name), h("div", { class: "d" }, details), note ? h("div", { class: "plugin-effect" }, note) : null),
    h("div", { class: "row plugin-actions" }, actions));
  const button = (...args) => { const node = pluginButton(...args); node.disabled = busy; return node; };
  const sections = [];
  if (steps.length) sections.push(h("section", { class: "plugin-pending" },
    heading(tr("Finish these updates"), steps.length, tr("BillCraft does not use these until you finish")),
    h("div", { class: "plugin-list" }, steps.map((step) => row(installed(step.id), step.name,
      [step.kind === "exporter" ? tr`Version ${displayVersion(step.version)} needs new access for the destination “${step.destination.name || step.name}”` : finishesStep(step) ? tr`Version ${displayVersion(step.version)} needs your approval` : tr`Version ${displayVersion(step.version)} needs an approval`, " · ", h("b", {}, step.organization.name)],
      finishesStep(step) ? null : step.kind === "exporter" ? tr("An administrator has to do this.") : tr("An administrator, or somebody who may approve plugins, has to do this."), [h("span", { class: "pill warn" }, tr("Paused")), stepActions(step)])))));
  if (updates.length || blocked.length || running || choice) {
    // An update replaces the edits of a person, so it needs a look first.
    const safe = all.filter((update) => !update.edited);
    const scope = choice ? h("nav", { class: "seg", "aria-label": tr("Organizations to update") }, [[true, S.orgs.find((org) => org.id === currentOrg)?.name ?? tr("This organization")], [false, tr("All organizations")]].map(([here, label]) =>
      h("button", { class: !!S.ui.pluginUpdatesHere === here ? "on" : "", "aria-pressed": String(!!S.ui.pluginUpdatesHere === here), onclick: () => { S.ui.pluginUpdatesHere = here; drawPluginBadge(); drawPendingPlugins?.(); } }, label))) : null;
    sections.push(h("section", { class: "plugin-pending" },
      heading(tr("Updates"), updates.length, running ? tr`Updating ${Math.min(pluginUpdating.completed + 1, pluginUpdating.total)} of ${pluginUpdating.total}…` : pendingPlugins.verified_at ? tr`Catalog from ${fmtTime(pendingPlugins.verified_at)}` : "",
        [scope, groupUpdates(safe).length > 1 && may("plugins:change") ? button(tr`Update all ${groupUpdates(safe).length}`, () => updatePlugins(groupUpdates(safe).flat()), "primary") : null]),
      updates.length ? h("div", { class: "plugin-list" }, updates.map((group) => {
        const [update] = group;
        const plugin = { id: update.id, name: update.name, homepage: update.homepage, is_modified: update.edited };
        const review = () => previewPlugin(plugin, "update", update, group);
        const edited = update.edited ? tr("You edited this plugin. The update replaces your changes.") : null;
        return row(plugin, plugin.name, [pluginKindLabel(update.plugin_kind), " · ", displayVersion(update.installed), " → ", h("b", {}, displayVersion(update.version)), choice && !S.ui.pluginUpdatesHere ? [" · ", organizationNames(group)] : null],
          [edited, updateEffect(group)].filter(Boolean).join(" ") || null,
          !may("plugins:change") ? [] : edited ? [button(tr("Review"), review)] : [button(tr("Changes"), review, "ghost"), button(tr("Update"), () => updatePlugins(group))]);
      })) : running || blocked.length ? null : h("p", { class: "muted" }, tr("No updates in this organization")),
      blocked.map((message) => h("p", { class: "muted small" }, message))));
  }
  const errors = running ? [] : (pluginUpdating?.errors ?? []).filter(({ id, organization }) => pendingPlugins.updates.some((update) => update.id === id && update.organization.id === organization && updateInScope(update)));
  if (errors.length) sections.push(h("div", { class: "notice", role: "alert" },
    h("p", {}, tr("Some plugins were not updated.")), h("ul", {}, errors.map(({ message }) => h("li", {}, message)))));
  return sections;
}

// Installs a package, first asking to confirm its service terms if the server requires it.
async function installPlugin(path, body, installed, opener, org = currentOrg) {
  let plugin;
  try {
    plugin = await api("POST", path, body, org);
  } catch (error) {
    const review = error.data?.terms_review;
    if (!review) throw error;
    supplierTermsDialog(review, tr("Confirm and install"), async (close) => {
      const confirmed = await api("POST", path, { ...body, accept_terms: true, package_revision: review.package_revision }, org);
      close();
      await Promise.resolve(installed(confirmed)).catch(fail);
    }, { note: tr("Each organization accepts the terms separately before its first lookup."), pending: tr("Installing…"), returnFocus: opener });
    return;
  }
  await installed(plugin);
}

const installedPlugin = (id) => S.plugins.find((p) => p.id === id || p.id === `included:${id}`) || S.plugins.find((p) => p.kind === "financial-integration" && p.definition?.id === id);
const pluginSetupPath = (id) => `#/settings/plugin/${encodeURIComponent(id)}`;

function deletePlugin(p) {
  const org = currentOrg;
  confirmBox(tr("Delete plugin"), tr`Delete ${p.name}?${{ "financial-integration": tr(" This also turns off its connection and deletes the key."), "ocr-provider": tr(" This also deletes the saved keys for it.") }[p.kind] || ""}`, tr("Delete"), async () => {
    await api("DELETE", pluginPath(p), undefined, org);
    if (parts()[1] === "plugin") location.replace("#/settings/plugins");
    await refreshPlugins(tr("Plugin deleted"));
  });
}

// Plugins that the settings of the organization need but that are not installed. The settings stay.
const missingPlugin = (type, id) => S.state?.missingPlugins?.find((p) => p.kind === type && p.id === id);
const pluginSearchPath = (type, id) => `#/settings/plugins/${type}/${encodeURIComponent(id)}`;
function pluginMissing(type, id, effect = "") {
  const name = id ? tr`The plugin ${id}` : tr("This plugin");
  return [h("p", { class: "notice" }, [tr`${name} is not installed.`, effect].filter(Boolean).join(" ")),
    !may("plugins:change") ? null : h("a", { class: "btn", href: type ? pluginSearchPath(type, id) : "#/settings/plugins" }, type ? tr("Find plugin") : tr("Browse plugins"))];
}
// Without a readable package ID, only the file name can tell which plugin it is.
const isCatalogFile = (p, type, id) => pluginType(p, catalogIsCollector) === type && (p.id ?? p.file.split("/").pop().replace(/\.(json|zip)$/, "")) === id;

function pluginSetup(id) {
  const plugin = installedPlugin(id);
  const type = plugin && pluginType(plugin, isInvoiceCollector);
  if (!setsUpPlugin(plugin ? type : missingPlugin("ocr", id) ? "ocr" : "erp")) return h("div", { class: "content" }, h("p", { class: "notice" }, type === "erp" || !plugin && !missingPlugin("ocr", id) ? tr("Only administrators can set up this plugin.") : tr("An administrator, or somebody who may approve plugins, has to do this.")));
  if (type === "provider") return supplierSetup(plugin);
  if (type === "erp") return erpSetup(plugin.definition.id, plugin);
  if (type === "ocr") return ocrSetup(plugin.definition.id, plugin);
  if (!plugin && missingPlugin("ocr", id)) return ocrSetup(id);
  // The connection of an ERP plugin stays when the plugin is deleted.
  if (!plugin) return erpSetup(id);
  return pluginsSettings(type);
}

// Every plugin that connects to a service has these sections, in this order.
const SETUP_SECTIONS = {
  connection: [tr("Connection"), tr("Where to connect, and with which account.")],
  programs: [tr("Programs"), tr("What this plugin needs on the computer that runs BillCraft.")],
  requests: [tr("Data it sends"), tr("BillCraft allows only these requests. It adds the key itself, so the plugin never sees it.")],
  options: [tr("Options"), tr("How BillCraft uses this plugin.")],
  live: [tr("Live connection"), tr("BillCraft opens it, so the ERP needs no access to this computer. It shows changes in the ERP right away instead of after the next scheduled read.")],
  enable: [tr("Turn on"), tr("This allows the requests listed above for this organization.")],
  localRequests: [tr("Data it sends"), tr("This plugin works without the internet.")],
  localEnable: [tr("Turn on"), tr("This applies to this organization.")],
  remove: [tr("Remove"), tr("Other organizations keep their own copy of the plugin.")],
};
function setupSection(id, ...content) {
  const [title, hint] = SETUP_SECTIONS[id];
  return h("section", { class: "setup-section" }, h("div", { class: "setup-about" }, h("h2", {}, title), h("p", { class: "muted" }, hint)), h("div", { class: "setup-body" }, content));
}
const setupStatus = (message) => h("p", { class: "setup-status", role: "status", tabindex: -1 }, message || "");
const setupRequests = (requests) => requests.length ? h("div", { class: "rows" }, requests.map(([title, detail]) => rowItem(title, detail))) : h("p", { class: "muted" }, tr("None. The plugin works inside BillCraft."));
function setupLayout({ name, website, meta, description, state: [label, kind], action, status }, ...sections) {
  return [
    h("div", { class: "setup-head" }, avatar(name, "avatar", website),
      h("div", { class: "t" }, h("b", {}, name), h("div", { class: "muted" }, meta.filter(Boolean).join(" · ")), description ? h("div", {}, description) : null),
      h("span", { class: `pill ${kind}` }, kind === "on" ? tr`${label} for ${S.state?.organization || tr("this organization")}` : label), action),
    status, sections,
  ].flat(Infinity).filter(Boolean);
}

const providerState = (provider) => provider.active ? [tr("On"), "on"] : provider.credential_source === "saved" ? [tr("Off"), ""] : [tr("Not set up"), "", "unset"];
// Whether each data provider, ERP and OCR plugin is set up for the organization, by plugin ID.
let pluginStates = { org: null, states: new Map() };
async function loadPluginStates() {
  const org = currentOrg;
  const has = (type) => S.plugins.some((p) => pluginType(p, isInvoiceCollector) === type);
  const [ocr, providers, erp] = await Promise.all([
    has("ocr") ? api("GET", "/api/payment-ocr").catch(() => null) : null,
    has("provider") ? api("GET", "/api/supplier-providers").catch(() => null) : null,
    has("erp") ? api("GET", "/api/erp-connection").catch(() => null) : null,
  ]);
  const states = new Map();
  if (ocr) for (const p of S.plugins.filter((plugin) => pluginType(plugin, isInvoiceCollector) === "ocr")) states.set(p.id, ocrState(ocr, p.definition?.id));
  for (const provider of providers ?? []) states.set(provider.id, providerState(provider));
  if (erp) {
    for (const p of S.plugins.filter((plugin) => pluginType(plugin, isInvoiceCollector) === "erp")) {
      const status = erpConnectionOf(erp, p.definition?.id)?.status;
      states.set(p.id, status === "enabled" ? [tr("On"), "on"] : status === "approval_required" ? [tr("Needs approval"), "warn"] : status ? [tr("Off"), ""] : [tr("Not set up"), "", "unset"]);
    }
  }
  if (org === currentOrg) pluginStates = { org, states };
}

const pluginButton = (label, action, cls = "") => h("button", { class: `btn sm ${cls}`, onclick: async (event) => {
  const target = event.currentTarget;
  target.disabled = true;
  try { await action(target); } catch (e) { fail(e); } finally { target.disabled = false; }
} }, label);

function pluginActions() {
  if (!may("plugins:change")) return null;
  return h("div", { class: "row" },
    h("button", { class: "btn sm", disabled: !!pluginUpdateCheck?.running || !!pluginUpdating?.running || !(S.orgs.length > 1 || S.plugins.some(pluginCheckable)), onclick: () => checkAllPluginUpdates().catch(fail) },
      pluginUpdateCheck?.running ? tr("Checking for updates…") : tr("Check for updates")),
    ...!can("admin") ? [] : [pluginButton(tr("Manage sources"), managePluginSources),
    pluginButton(tr("Add from URL"), (opener) => {
      const org = currentOrg, url = inp("", { placeholder: "https://…" });
      modal(tr("Add plugin from URL"), field(tr("Plugin JSON or ZIP URL"), url), [{ label: tr("Add"), class: "primary", onclick: () => installPlugin("/api/plugins/import", { url: url.value }, async (installed) => {
        const view = parts()[2];
        const type = pluginType(installed, isInvoiceCollector);
        if (view && view !== type) location.hash = `#/settings/plugins/${type}`;
        await refreshPlugins(tr("Plugin added"));
      }, opener, org) }]);
    }),
    pluginButton(tr("New collector"), async () => { const org = currentOrg; editPlugin(await api("GET", "/api/plugins/example"), null, org); })]);
}

function pluginsSettings(type = "", focus = "") {
  if (!PLUGIN_TYPES[type]) type = "";
  const org = currentOrg;
  const tab = focus ? "all" : S.ui.pluginTab;
  const inView = (p, collector) => !type || pluginType(p, collector) === type;
  const sources = S.pluginSources.filter((s) => tab === "all" || s.id === tab);
  const search = inp(focus || S.ui.pluginSearch || "", { type: "search", "aria-label": tr("Search plugins"), placeholder: tr("Search plugins") });
  const missing = h("div"), pending = h("div"), installed = h("div"), available = h("div");
  const matches = (...values) => values.join(" ").toLowerCase().includes(search.value.trim().toLowerCase());
  const count = (n, text, none) => n ? [text(n), "on"] : [none, ""];
  // The status and main action of a plugin; the rest is in its menu.
  const pluginState = (p) => {
    switch (pluginType(p, isInvoiceCollector)) {
      case "collector": return [count(S.integrations.filter((i) => i.plugin_id === p.id).length, (n) => trn(n, "{0} integration", "{0} integrations", n), tr("No integration")), may("integrations:change") ? pluginButton(tr("Add integration"), () => newPluginIntegration(p)) : null];
      case "exporter": {
        if (p.replaced) return [null, null];
        const id = p.definition?.id;
        return [count(S.destinations.filter((d) => d.exporter_id === id).length, (n) => trn(n, "{0} destination", "{0} destinations", n), tr("No destination")),
          can("admin") ? pluginButton(tr("Add destination"), () => newDestination(p.definition)) : null];
      }
      case "provider": if (p.kind !== "supplier-data-provider" || !(p.definition?.adapter || p.definition?.wasmAbiVersion)) return [null, null];
      // falls through
      default: {
        const state = pluginStates.org === org ? pluginStates.states.get(p.id) : null;
        return [state, !setsUpPlugin(pluginType(p, isInvoiceCollector)) ? null : h("a", { class: "btn sm", href: pluginSetupPath(p.id) }, state?.[2] === "unset" ? tr("Set up") : tr("Settings"))];
      }
    }
  };
  const pluginMenu = (p) => {
    const path = pluginPath(p);
    const items = [
      p.definition?.wasmAbiVersion || !can("admin") ? null : [tr("Edit"), () => editPlugin(p.definition, p)],
      pluginCheckable(p) ? [tr("Check for update"), async () => {
        const result = await api("POST", path + "/check");
        const version = result.latest_version && displayVersion(result.latest_version);
        const blocked = result.blocked_update && blockedUpdate(result.blocked_update);
        const message = result.catalog_warning
          ? (version ? tr`Could not refresh the catalog. Cached update to version ${version} is available.` : tr("Could not check for updates. Showing the last verified catalog."))
          : (version ? tr`Version ${version} available` : blocked ? "" : tr("Plugin is up to date"));
        await refreshPlugins([message, blocked].filter(Boolean).join(" · "));
      }] : null,
      p.is_modified && can("admin") ? [tr("Reset"), () => previewPlugin(p, "reset")] : null,
      // Other plugins have a source that every organization can install them from.
      can("admin") && S.orgs.length > 1 && isInvoiceCollector(p) && (p.is_modified || !(p.source_file || (p.source_url && p.source_url !== "demo"))) ? [tr("Copy to another organization"), () => copyPlugin(p)] : null,
      managesPlugin(p) && (can("admin") || !p.connected) ? [tr("Delete"), () => deletePlugin(p), "danger"] : null,
    ].filter(Boolean);
    if (!items.length) return null;
    return h("button", { class: "icon-btn", title: tr("More actions"), "aria-label": tr`More actions for ${p.name}`, onclick: (event) => {
      const close = popup(event.currentTarget, items.map(([label, action, cls = ""]) => h("button", { class: `mi ${cls}`, onclick: async () => {
        close();
        try { await action(); } catch (error) { fail(error); }
      } }, label)));
    } }, "•••");
  };
  const stateControls = new Map();
  const drawState = (p, target) => {
    const [state, action] = pluginState(p);
    target.replaceChildren(...[state ? h("span", { class: `pill ${state[1]}` }, state[0]) : null, action].filter(Boolean));
  };
  const drawPending = () => pending.replaceChildren(...pendingSections((p) => inView(p, isInvoiceCollector) && matches(p.name, p.file_path, p.description)));
  const drawInstalled = () => {
    stateControls.clear();
    const plugins = S.plugins.filter((p) => inView(p, isInvoiceCollector) && matches(p.name, pluginText(p.name, p.definition), p.file_path, p.description));
    const rows = plugins.map((p) => {
      const state = h("div", { class: "row" });
      drawState(p, state);
      stateControls.set(p, state);
      return h("div", { class: "rowi plugin-row", title: serverText(p.file_path) }, avatar(p.name, "avatar", p.homepage),
        h("div", { class: "t" }, h("b", {}, pluginText(p.name, p.definition)),
          h("div", { class: "d" }, [pluginKindLabel(p.kind), p.included ? tr("Included with BillCraft") : displayVersion(p.version), p.is_modified ? tr("Locally edited") : "", p.definition?.adapter ? tr("Legacy provider") : ""].filter(Boolean).join(" · ")),
          p.conflict ? h("div", { class: "plugin-incompatible" }, serverText(p.conflict)) : null),
        h("div", { class: "row plugin-actions" }, state, p.included ? null : pluginMenu(p)));
    });
    if ((!type || type === "collector") && matches(tr("Email"), "IMAP inbox")) {
      const [label, kind] = count(S.integrations.filter((i) => i.kind === "email").length, (n) => trn(n, "{0} integration", "{0} integrations", n), tr("No integration"));
      rows.push(h("div", { class: "rowi plugin-row" }, h("span", { class: "avatar" }, icon("mail")),
        h("div", { class: "t" }, h("b", {}, tr("Email")), h("div", { class: "d" }, tr("Invoice collector for an IMAP inbox · Included with BillCraft"))),
        h("div", { class: "row plugin-actions" }, h("span", { class: `pill ${kind}` }, label), may("integrations:change") ? pluginButton(tr("Add integration"), newEmailIntegration) : null)));
    }
    if ((!type || type === "collector") && matches(tr("Test invoices"), "random sample generator")) {
      const [label, kind] = count(S.integrations.filter((i) => i.kind === "test").length, (n) => trn(n, "{0} integration", "{0} integrations", n), tr("No integration"));
      rows.push(h("div", { class: "rowi plugin-row" }, h("span", { class: "avatar" }, icon("flask")),
        h("div", { class: "t" }, h("b", {}, tr("Test invoices")), h("div", { class: "d" }, tr("Makes random invoices to try BillCraft with · Included with BillCraft"))),
        h("div", { class: "row plugin-actions" }, h("span", { class: `pill ${kind}` }, label), may("integrations:change") ? pluginButton(tr("Add integration"), newTestIntegration) : null)));
    }
    installed.replaceChildren(h("h2", {}, tr("Installed")), rows.length ? h("div", { class: "plugin-list" }, rows) : h("p", { class: "muted" }, tr("No matching installed plugins")));
  };
  const stores = sel(tab, [["all", tr("All sources")], ...S.pluginSources.map((s) => [s.id, s.name])], { "aria-label": tr("Plugin source"), onchange: (e) => {
    S.ui.pluginTab = e.target.value;
    if (focus) {
      S.ui.pluginSearch = search.value;
      location.hash = `#/settings/plugins/${type}`;
    } else renderInPlace();
  } });
  const installButton = (source, p) => !may("plugins:change") ? null : pluginButton(tr("Install"), (opener) => installPlugin("/api/plugins/install",
    { source: source.id, file: p.file, version: p.version, sha256: p.sha256 }, () => refreshPlugins(tr("Plugin installed")), opener));
  const drawMissing = () => {
    const rows = (S.state?.missingPlugins ?? []).filter((p) => !type || p.kind === type).map((needed) => {
      const catalogs = S.pluginSources.map((source) => [source, pluginCatalogs.get(source.id)]);
      const [source, offered] = catalogs.flatMap(([from, catalog]) => (catalog?.plugins ?? []).filter((p) => isCatalogFile(p, needed.kind, needed.id)).map((p) => [from, p]))
        .sort(([, a], [, b]) => !!a.incompatibility - !!b.incompatibility)[0] ?? [];
      if (!matches(offered?.name || "", needed.id, ...needed.used_by.map((use) => use.name))) return null;
      const waiting = catalogs.some(([, catalog]) => !catalog || catalog.loading);
      const failed = catalogs.some(([, catalog]) => catalog?.error);
      const problem = offered ? serverText(offered.incompatibility) : waiting ? "" : failed ? tr("Not every plugin source could be read, so BillCraft does not know where to get this plugin. Refresh the catalog.") : tr("Your plugin sources do not have this plugin. Add its source or its URL.");
      return h("div", { class: "rowi plugin-row" }, avatar(offered?.name || needed.id, "avatar"),
        h("div", { class: "t" }, h("b", {}, offered?.name || needed.id),
          h("div", { class: "d" }, [PLUGIN_NAMES[needed.kind], needed.used_by.length ? tr`Used by ${needed.used_by.map((use) => use.name || tr("a destination without a name")).join(", ")}` : tr("Set up for this organization")].join(" · ")),
          problem ? h("div", { class: "plugin-incompatible" }, problem) : null),
        h("div", { class: "row plugin-actions" }, h("span", { class: "pill warn" }, tr("Not installed")),
          ["erp", "ocr"].includes(needed.kind) && setsUpPlugin(needed.kind) ? h("a", { class: "btn sm", href: pluginSetupPath(needed.id) }, tr("Settings")) : null, offered && !offered.incompatibility ? installButton(source, offered) : null));
    }).filter(Boolean);
    missing.style.marginBottom = rows.length ? "24px" : "";
    missing.replaceChildren(...rows.length ? [h("h2", {}, tr("Needed but not installed")),
      h("p", { class: "muted" }, tr("The settings and saved data stay. Work continues after you install the plugin, and a changed plugin needs your approval first.")), h("div", { class: "plugin-list" }, rows)] : []);
  };
  const drawAvailable = (refresh = false) => {
    drawMissing();
    available.replaceChildren(h("div", { class: "row plugin-available" }, h("h2", {}, tr("Available")), h("span", { class: "spacer" }), stores,
      sources.length ? pluginButton(tr("Refresh catalog"), () => { sources.forEach((s) => pluginCatalogs.delete(s.id)); drawAvailable(true); }) : null));
    for (const source of sources) {
      const catalog = pluginCatalogs.get(source.id);
      if (tab === "all") available.append(h("h3", {}, source.name));
      if (!catalog) {
        const request = { loading: true };
        pluginCatalogs.set(source.id, request);
        const settled = (result) => {
          if (pluginCatalogs.get(source.id) !== request) return;
          pluginCatalogs.set(source.id, result);
          drawPluginCatalogs();
          // The server now has this catalog, so it knows the updates in it.
          if (source.source_type === "index") loadPendingPlugins().catch(() => {});
        };
        api("GET", `/api/plugins/catalog?source=${encodeURIComponent(source.id)}${refresh && source.source_type === "index" ? "&refresh=true" : ""}`)
          .then(settled, (error) => settled({ error: error.message }));
      }
      if (!catalog || catalog.loading) {
        available.append(h("p", { class: "muted" }, tr("Loading catalog…")));
        continue;
      }
      if (catalog.error) {
        available.append(h("p", { class: "notice" }, serverText(catalog.error)));
        continue;
      }
      if (catalog.warning) available.append(h("p", { class: "notice", role: "status" },
        tr("Showing the last verified catalog"), catalog.verified_at ? tr` from ${new Date(catalog.verified_at).toLocaleString(locale)}.` : ".", " ", serverText(catalog.warning)));
      const installedFiles = new Set(S.plugins.filter((p) => p.source_category === source.id).map((p) => p.source_file));
      const plugins = catalog.plugins.filter((p) => inView(p, catalogIsCollector) && !installedFiles.has(p.file) && matches(p.name, p.file, p.location));
      available.append(plugins.length ? h("div", { class: "plugin-grid" }, plugins.map((p) => h("div", { class: "rowi plugin-card" }, avatar(p.name || p.file, "avatar"),
        h("div", { class: "t" }, h("b", {}, p.name || p.file),
          h("div", { class: "d" }, [pluginKindLabel(p.kind), p.version ? displayVersion(p.version) : ""].filter(Boolean).join(" · ")),
          p.incompatibility ? h("div", { class: "plugin-incompatible" }, serverText(p.incompatibility)) : null,
          h("details", { class: "d" }, h("summary", {}, tr("Details")), h("div", {}, p.location), isExporter(p) ? exporterAccess(p.host_capability, []) : supplierDestinations(p.host_capability))),
        p.incompatibility ? h("span", { class: "pill" }, tr("Incompatible")) : installButton(source, p)))) : h("p", { class: "muted" }, tr("No matching plugins available")));
    }
  };
  search.addEventListener("input", () => {
    S.ui.pluginSearch = search.value;
    if (focus) history.replaceState(null, "", `#/settings/plugins/${type}`);
    drawPending();
    drawInstalled();
    drawAvailable();
  });
  // Its numbers are about the organization that was checked, unless all were.
  const checked = pluginUpdateCheck && (pluginUpdateCheck.org ?? currentOrg) === currentOrg ? pluginUpdateCheck : null;
  const blockedElsewhere = (checked?.blocked ?? []).filter(({ id, organization }) => !pendingPlugins?.blocked.some((entry) => entry.id === id && entry.organization.id === (organization?.id ?? currentOrg)));
  const wrap = h("div", { class: "content plugins-page" },
    h("div", { class: "row plugin-toolbar" },
      h("nav", { class: "seg", "aria-label": tr("Plugin type") }, [["", tr("All")], ...Object.entries(PLUGIN_TYPES)].map(([id, label]) =>
        h("a", { href: `#/settings/plugins${id && "/" + id}`, class: id === type ? "on" : "", "aria-current": id === type ? "page" : null }, label))),
      search),
    checked ? h("div", { role: "status", "aria-live": "polite", style: "margin-bottom:12px" },
      h("p", { class: "muted" }, checked.running
        ? tr`Checking plugins: ${checked.completed} of ${checked.total}`
        : tr`Updates for ${checked.total} plugins: ${checked.updates} updates available, ${checked.current} up to date, ${checked.errors.length} failed${checked.unchecked ? tr`, ${checked.unchecked} unchecked` : ""}.`),
      checked.catalogWarning && checked.unchecked
        ? h("p", { class: "notice" }, tr("The official catalog could not be refreshed. Updates from the last verified catalog are still shown."))
        : null,
      // The list of updates already names those of the official catalog.
      blockedElsewhere.length ? h("div", { class: "notice" },
        h("p", {}, tr("Some updates need a newer BillCraft version.")),
        h("ul", {}, blockedElsewhere.map(({ message }) => h("li", {}, message)))) : null,
      checked.errors.length ? h("div", { class: "notice" },
        h("p", {}, tr("Some plugins could not be checked. Try checking them again.")),
        h("ul", {}, checked.errors.map((error) => h("li", {}, error)))) : null) : null,
    missing, pending, installed, available);
  drawPluginCatalogs = drawAvailable;
  drawPendingPlugins = drawPending;
  drawPending();
  if (!pluginUpdating?.running && !pluginUpdateCheck?.running) loadPendingPlugins().catch(fail);
  drawInstalled();
  drawAvailable();
  loadPluginStates().then(() => { if (org === currentOrg) for (const [p, target] of stateControls) drawState(p, target); });
  return wrap;
}

function copyPlugin(plugin) {
  const org = currentOrg, others = S.orgs.filter((other) => other.id !== org);
  const target = sel(others[0].id, others.map((other) => [other.id, other.name]), { "aria-label": tr("Organization") });
  const copy = (to, token) => api("POST", pluginPath(plugin) + "/copy", { organization: to.id, token }, org);
  const done = async (to) => { await loadPendingPlugins({ changed: true }).catch(fail); toast(tr`${plugin.name} copied to ${to.name}`); };
  modal(tr`Copy ${plugin.name}`, [field(tr("Organization"), target), h("p", { class: "muted small" }, tr("Integrations, keys and approvals are not copied."))], [{ label: tr("Copy"), class: "primary", onclick: async () => {
    const to = others.find((other) => other.id === target.value);
    const { replace } = await copy(to);
    if (!replace) return done(to);
    modal(tr`Replace ${plugin.name} in ${to.name}?`, [
      h("p", { class: "muted" }, replace.edited ? tr("This organization already has the plugin and edited it. The copy replaces it with these changes.") : tr("This organization already has the plugin. The copy replaces it with these changes.")),
      pluginDiff(replace.diff),
    ], [{ label: tr("Replace"), class: "primary", onclick: async () => { await copy(to, replace.token); await done(to); } }], true);
  } }]);
}

async function previewPlugin(plugin, operation, selected, group = []) {
  const path = pluginPath(plugin), org = selected?.organization?.id ?? currentOrg;
  const selection = selected?.sha256 ? `&version=${encodeURIComponent(selected.version)}&sha256=${encodeURIComponent(selected.sha256)}` : "";
  const preview = await api("GET", path + "/preview?operation=" + operation + selection, undefined, org);
  const updating = operation === "update";
  const title = updating ? tr`Update ${plugin.name} to ${displayVersion(preview.version)}` : tr`Reset ${plugin.name}`;
  modal(title, [
    h("p", { class: "muted" }, updating && !plugin.is_modified
      ? tr("Review the changes to the installed definition.")
      : tr("Applying this change replaces your local edits.")),
    updating && group.length && S.orgs.length > 1 ? h("p", {}, tr`Updates it in: ${organizationNames(group)}`) : null,
    // The definition of a collector is its code, which only administrators see.
    preview.diff === undefined ? h("p", {}, preview.new_sites.length ? tr`The new version uses other websites: ${preview.new_sites.join(", ")}` : tr("The new version uses the same websites as before.")) : pluginDiff(preview.diff),
  ].filter(Boolean), [{ label: updating ? tr("Update") : tr("Reset"), class: "primary", onclick: async () => {
    if (group.length > 1) return updatePlugins(group, preview.diff);
    if (updating) {
      await api("POST", path + "/update", { version: preview.version, token: preview.token }, org);
    } else await api("POST", path + "/reset?token=" + encodeURIComponent(preview.token), undefined, org);
    await refreshPlugins(updating ? tr("Plugin updated") : tr("Plugin reset"));
  } }], true);
}

const pluginDiff = (diff) => h("pre", { class: "log mono plugin-diff" }, diff.split("\n").map((line) =>
  h("span", { class: line.startsWith("+ ") ? "plugin-added" : line.startsWith("- ") ? "plugin-removed" : "" }, line + "\n")));

async function managePluginSources() {
  // Sources may have changed in another tab or since the settings page loaded.
  await reload("pluginSources");
  const name = inp("");
  const sourceTypes = [["local", tr("Local folder")], ["http", tr("HTTP(S) directory")], ["git", tr("Git repository")]];
  const type = sel("local", sourceTypes);
  const location = inp("");
  const refresh = async () => { await reload("pluginSources"); renderInPlace(); };
  const edit = (source) => {
    const name = inp(source.name);
    const type = sel(source.source_type, sourceTypes);
    const location = inp(source.location);
    modal(tr("Edit plugin source"), [field(tr("Name"), name), field(tr("Source type"), type), field(tr("Location"), location)],
      [{ label: tr("Save source"), class: "primary", onclick: async () => {
        await api("PATCH", `/api/plugin-sources/${encodeURIComponent(source.id)}`, { name: name.value, source_type: type.value, location: location.value });
        pluginCatalogs.delete(source.id);
        await refresh();
        close();
      } }]);
  };
  const close = modal(tr("Plugin sources"), [
    h("div", { class: "rows" }, S.pluginSources.map((s) => rowItem(s.name, s.location,
      ["official", "billcraft-exporters"].includes(s.id) ? null : h("div", { class: "row" },
        h("button", { class: "btn sm", onclick: () => edit(s) }, tr("Edit")),
        h("button", { class: "btn sm danger", onclick: async () => {
          try {
            await api("DELETE", `/api/plugin-sources/${encodeURIComponent(s.id)}`);
            pluginCatalogs.delete(s.id);
            if (S.ui.pluginTab === s.id) S.ui.pluginTab = "all";
            await refresh();
            close();
          } catch (e) { fail(e); }
        } }, tr("Remove")))))),
    field(tr("Name"), name), field(tr("Source type"), type),
    field(tr("Location"), location, tr("Local: an absolute server folder. HTTP(S): a directory URL listing plugin files. Git: an HTTPS repository containing plugins/ or plugins-v2/.")),
  ], [{ label: tr("Add source"), class: "primary", onclick: async () => {
    const source = await api("POST", "/api/plugin-sources", { name: name.value, source_type: type.value, location: location.value });
    S.ui.pluginTab = source.id;
    await refresh();
  } }]);
}

function editPlugin(def, plugin, org = currentOrg) {
  const ta = h("textarea", { class: "mono", style: "min-height:55vh", spellcheck: "false" }, JSON.stringify(def, null, 2));
  modal(plugin ? tr`Edit ${plugin.name}` : tr("New plugin"), ta, [{ label: tr("Save plugin"), class: "primary", onclick: async () => {
    await api(plugin ? "PUT" : "POST", plugin ? pluginPath(plugin) : "/api/plugins", { definition: ta.value }, org);
    await refreshPlugins(tr("Plugin saved"));
  } }], true);
}

// ---------- vendors ----------
const INVOICE_VENDOR_FIELDS = {
  contact_email: "vendor_email", website: "vendor_website", postal_address: "vendor_address",
  tax_id: "vendor_tax_id", vat_id: "vendor_vat_id",
};

function invoiceBankAccounts(data) {
  const saved = data?.invoice_details?.accounts;
  if (Array.isArray(saved)) {
    return saved.filter((account) => account.iban).map((account) => ({
      iban: account.iban, bic: account.bic, payee: account.payee, source: tr("Saved invoice account"),
    }));
  }
  const candidateAccount = (row, source) => ({
    iban: row.iban?.value, bic: row.bic?.value, payee: row.payee?.value,
    evidence: row.iban?.evidence, source,
  });
  const extracted = (data?.invoice_detail_suggestions?.details?.accounts || [])
    .map((row) => candidateAccount(row, tr("Extracted invoice account")));
  const printed = (data?.analysis?.instructions || [])
    .filter((instruction) => instruction.invoice_text && instruction.printed?.iban?.state === "value")
    .map(({ printed }) => candidateAccount(
      Object.fromEntries(Object.entries(printed).filter(([, field]) => field.state === "value")),
      tr("Printed invoice account")));
  return [...extracted, ...printed].filter((account) => account.iban);
}

// Values that only differ in how they are written count as the same.
const plainText = (value) => String(value ?? "").trim().toLowerCase();
const VENDOR_COMPARE = {
  contact_email: plainText,
  website: (value) => plainText(value).replace(/^https?:\/\//, "").replace(/^www\./, "").replace(/\/+$/, ""),
  postal_address: (value) => plainText(value).replace(/stra(ß|ss)e(?![\p{L}])/gu, "str").match(/[\p{L}\p{N}]+/gu)?.sort().join(" ") || "",
  tax_id: (value) => plainText(value).replace(/[^\p{L}\p{N}]/gu, ""),
  vat_id: (value) => plainText(value).replace(/[^\p{L}\p{N}]/gu, ""),
};
const VENDOR_LABELS = { contact_email: tr("Email"), website: tr("Website"), postal_address: tr("Address"), tax_id: tr("Tax ID"), vat_id: tr("VAT ID") };
const plainIban = (value) => String(value ?? "").replace(/\s/g, "").toUpperCase();
const printIban = (value) => plainIban(value).replace(/(.{4})(?=.)/g, "$1 ");
const vendorIbans = (vendor) => [vendor?.iban, ...(vendor?.other_accounts || []).map(({ iban }) => iban)].filter(Boolean).map(plainIban);
const otherIban = (vendor, ibans) => {
  const saved = vendorIbans(vendor);
  return Boolean(saved.length && ibans?.length) && !ibans.some((iban) => saved.includes(plainIban(iban)));
};
const validIban = (iban) => /^[A-Z]{2}\d{2}[A-Z0-9]{11,30}$/.test(iban)
  && [...iban.slice(4) + iban.slice(0, 4)].map((char) => parseInt(char, 36)).join("").match(/.{1,7}/g).reduce((rest, part) => Number(rest + part) % 97, "") === 1;
const validBic = (bic) => /^[A-Z]{6}[A-Z0-9]{2}([A-Z0-9]{3})?$/.test(bic);

// The bank accounts of a vendor: the default one on top, the others below it. The person can change them
// here, but nothing is saved until the form is.
function vendorAccounts(vendor) {
  let accounts = [{ iban: vendor?.iban || "", bic: vendor?.bic || "" }, ...(vendor?.other_accounts || []).map((account) => ({ ...account }))].filter(({ iban, bic }) => iban || bic);
  let editor = null;
  const body = h("div", { class: "vendor-accounts" });
  const add = h("button", { type: "button", class: "btn sm ghost vendor-account-add", onclick: () => edit(null) }, icon("plus"), tr("Add IBAN"));
  const named = (account) => printIban(account.iban) || account.bic;
  const text = (account, main) => h("div", { class: "vendor-account-text" }, main ? h("div", { class: "small muted" }, tr("Default account")) : null,
    h("div", { class: "vendor-account-iban" }, printIban(account.iban) || tr("No IBAN")), h("div", { class: "small muted" }, account.bic || tr("No BIC")));
  const row = (account, index) => {
    if (editor && editor.account === account) return editor.element;
    return h("div", { class: index ? "vendor-account" : "vendor-account default" }, text(account, !index), h("div", { class: "vendor-account-actions" },
      index ? h("button", { type: "button", class: "btn sm", "aria-label": tr`Make ${named(account)} the default`, onclick: () => {
        if (!settle()) return;
        accounts = [account, ...accounts.filter((other) => other !== account)];
        draw();
        focus();
      } }, tr("Make default")) : null,
      h("button", { type: "button", class: "icon-btn", title: tr("Edit"), "aria-label": tr`Edit ${named(account)}`, onclick: () => edit(account) }, icon("pencil")),
      h("button", { type: "button", class: "icon-btn", title: tr("Delete"), "aria-label": tr`Delete ${named(account)}`, onclick: () => {
        accounts = accounts.filter((other) => other !== account);
        draw();
        focus();
      } }, icon("trash"))));
  };
  // A BIC that was saved without an IBAN belongs to the first one that comes.
  const append = (account) => {
    const loose = accounts.find((other) => !other.iban)?.bic;
    accounts = [...accounts.filter((other) => other.iban), { ...account, bic: account.bic || loose || "" }];
  };
  const focus = () => (editor ? editor.iban : add).focus();
  const draw = () => {
    const rows = accounts.map(row);
    if (editor && !editor.account) rows.push(editor.element);
    body.replaceChildren(...rows.slice(0, 1), ...(rows.length > 1 ? [h("div", { class: "small muted vendor-account-others" }, tr("Also accepted")), ...rows.slice(1)] : []));
    add.hidden = Boolean(editor && !editor.account);
  };
  // Takes over what the person typed. An error names what is wrong, and the fields stay open.
  const commit = () => {
    if (!editor) return;
    const { account, iban: ibanInput, bic: bicInput } = editor;
    const iban = plainIban(ibanInput.value), bic = plainIban(bicInput.value);
    const untouched = account && iban === plainIban(account.iban) && bic === plainIban(account.bic);
    if (!untouched && (account || iban || bic)) {
      if (!iban) throw new Error(tr("Enter an IBAN, or delete the bank account."));
      if (!validIban(iban)) throw new Error(tr`${printIban(iban)} is not a valid IBAN. Check it for a typo.`);
      if (bic && !validBic(bic)) throw new Error(tr`${bic} is not a valid BIC. Correct it, or leave it empty.`);
      if (accounts.some((other) => other !== account && plainIban(other.iban) === iban)) throw new Error(tr`${printIban(iban)} is already in the list.`);
      if (account) Object.assign(account, { iban, bic });
      else append({ iban, bic });
    }
    editor = null;
  };
  const settle = () => {
    try { commit(); } catch (error) {
      editor.problem.textContent = error.message;
      editor.iban.focus();
      return false;
    }
    return true;
  };
  const edit = (account) => {
    if (!settle()) return;
    const done = () => { if (settle()) { draw(); focus(); } };
    const cancel = () => { editor = null; draw(); focus(); };
    const keys = { onkeydown: (event) => { if (event.key === "Enter") { event.preventDefault(); done(); } } };
    // Escape would also close the vendor form.
    const escape = (event) => { if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); cancel(); } };
    const iban = inp(printIban(account?.iban), { "aria-label": "IBAN", autocomplete: "off", ...keys });
    const bic = inp(account?.bic, { "aria-label": "BIC", autocomplete: "off", ...keys });
    const problem = h("div", { class: "small vendor-account-problem", role: "alert" });
    editor = { account, iban, bic, problem, element: h("div", { class: "vendor-account-editor", onkeydown: escape },
      h("label", {}, h("span", { class: "small muted" }, "IBAN"), iban), h("label", {}, h("span", { class: "small muted" }, tr("BIC (optional)")), bic), problem,
      h("div", { class: "vendor-account-actions" },
        h("button", { type: "button", class: "btn sm ghost", onclick: cancel }, tr("Cancel")),
        h("button", { type: "button", class: "btn sm primary", onclick: done }, tr("Done")))) };
    draw();
    iban.focus();
  };
  draw();
  return {
    element: h("fieldset", { class: "vendor-account-list" }, h("legend", {}, tr("Bank accounts")), body, add,
      h("div", { class: "small muted" }, tr("Invoices with one of these IBANs count as known."))),
    copy({ iban, bic }) {
      if (!settle()) return;
      if (!accounts.some((account) => plainIban(account.iban) === plainIban(iban))) append({ iban: plainIban(iban), bic });
      draw();
    },
    values() {
      if (editor) { commit(); draw(); }
      const [main, ...others] = accounts;
      // BillCraft also kept text as the BIC of the default account that is none. Other accounts cannot have it.
      const other_accounts = others.filter(({ iban }) => iban).map(({ iban, bic }) => ({ iban: plainIban(iban), bic: validBic(plainIban(bic)) ? plainIban(bic) : "" }));
      return { iban: plainIban(main?.iban), bic: (main?.bic || "").trim(), other_accounts };
    },
  };
}

// What the invoice says about the seller that the vendor does not have, or has in another way.
// `values` has the invoice's details by vendor field, `accounts` its bank accounts, and `evidence` the
// place of a detail in the PDF.
function vendorDifferences(vendor, values, accounts, evidence = {}) {
  const rows = Object.keys(VENDOR_LABELS).flatMap((key) => {
    const same = VENDOR_COMPARE[key];
    const value = String(values[key] ?? "").trim();
    if (!same(value) || same(value) === same(vendor[key])) return [];
    return [{ key, label: VENDOR_LABELS[key], saved: vendor[key] || "", value, evidence: evidence[key] }];
  });
  const known = new Map();
  for (const account of accounts) {
    const iban = plainIban(account.iban);
    if (iban && !known.get(iban)?.bic) known.set(iban, { ...known.get(iban), ...account, iban });
  }
  const main = known.get(plainIban(vendor.iban));
  if (main?.bic && !vendor.bic) rows.unshift({ key: "bic", label: "BIC", saved: "", value: main.bic });
  const saved = vendorIbans(vendor);
  const unknown = [...known.values()].filter(({ iban }) => !saved.includes(iban));
  // Next to a saved IBAN, others only count if the invoice clearly shows them as the vendor's.
  const other = otherIban(vendor, [...known.keys()]);
  const offered = saved.length && !other ? unknown.filter(({ labeled }) => labeled) : unknown;
  const single = offered.length === 1 && offered[0].labeled;
  rows.unshift(...offered.map((account) => ({ key: `iban ${account.iban}`, label: "IBAN", saved: "", account, evidence: account.evidence,
    value: [printIban(account.iban), account.payee].filter(Boolean).join(" · "), other, sure: single && !saved.length })));
  return rows;
}

// The notice in an invoice that offers to update its vendor. Without a click, the vendor stays as it is.
function vendorUpdateNotice(doc, update) {
  const element = h("div");
  // A tick only counts for the values that the person saw.
  const ticks = new Map();
  const seen = (row) => JSON.stringify([row.saved, row.value, row.account?.bic, row.account?.labeled, row.sure]);
  const ticked = { get: (row) => ticks.get(row.key)?.seen === seen(row) ? ticks.get(row.key).on : undefined,
    set: (row, on) => ticks.set(row.key, { seen: seen(row), on }) };
  let replace = false;
  let shown;
  const show = (values, accounts, org, evidence) => {
    const vendor = S.vendors.find((item) => item.id === doc.vendor_id);
    const rows = vendor && currentOrg === org ? vendorDifferences(vendor, values, accounts, evidence) : [];
    // A redraw would interrupt the person and make screen readers repeat the notice.
    const next = JSON.stringify([vendor, rows]);
    if (next === shown) return;
    shown = next;
    if (!rows.length) return element.replaceChildren();
    replace = false;
    const banks = rows.filter((row) => row.account);
    const other = banks.some((row) => row.other);
    const savedIbans = vendorIbans(vendor);
    const ownIban = banks.length && !banks.some((row) => row.account.labeled) ? tr("Check that the IBAN on the invoice is the vendor's and not your own.") : null;
    const button = h("button", { type: "button", class: "btn sm primary" }, tr("Update vendor"));
    const refresh = () => { button.disabled = !rows.some((row) => ticked.get(row)); };
    const line = (row) => {
      // A person has to choose what replaces a saved value, and which accounts to add if there are several.
      // An account without a label can belong to the customer, for example for a direct debit.
      if (ticked.get(row) === undefined) ticked.set(row, row.account ? row.sure : !row.saved);
      const box = h("input", { type: "checkbox", checked: ticked.get(row),
        "aria-label": `${row.saved ? tr("Replace") : tr("Add")} ${row.label}${banks.length > 1 && row.account ? ` ${printIban(row.account.iban)}` : ""}`,
        onchange: () => { ticked.set(row, box.checked); refresh(); } });
      const place = row.evidence;
      const page = h("span", {}, place ? h("button", { type: "button", class: "btn sm", "aria-label": tr`Source for ${row.label}, page ${place.page}`,
        "data-reads": true, onclick: () => paymentSource(doc, place, org, null, tr("Invoice source")) }, tr`Page ${place.page}`) : null);
      return h("div", { class: "vendor-difference" }, box, h("b", {}, row.label),
        h("div", {}, row.account && savedIbans.length ? h("span", { class: "muted" }, tr("new: ")) : h("span", { class: "muted" }, row.saved || tr("empty"), " → "), row.value), page);
    };
    const save = async () => {
      const chosen = rows.filter((row) => ticked.get(row));
      const details = chosen.filter((row) => !row.account);
      const payload = Object.fromEntries(details.map((row) => [row.key, row.value]));
      const expected = Object.fromEntries(details.map((row) => [row.key, vendor[row.key] || ""]));
      const added = chosen.filter((row) => row.account).map(({ account }) => ({ iban: account.iban, bic: account.bic || "" }));
      if (added.length) {
        Object.assign(expected, { iban: vendor.iban || "", bic: vendor.bic || "", other_accounts: vendor.other_accounts || [] });
        // The old BIC belongs to the old account.
        if (!vendor.iban || replace) Object.assign(payload, added.shift());
        if (added.length) payload.other_accounts = [...expected.other_accounts, ...added];
      }
      if (currentOrg !== org) throw new Error(tr("The organization changed. Open the invoice again."));
      await update(() => api("PATCH", `/api/vendors/${vendor.id}`, { ...payload, expected }));
      toast(tr`${vendor.name} updated`);
    };
    button.onclick = async () => {
      const added = banks.filter((row) => ticked.get(row)).map((row) => printIban(row.account.iban));
      const removed = tr`${printIban(vendor.iban)} is removed, so invoices that show only this IBAN wait for your review.`;
      if (savedIbans.length && added.length) {
        return confirmBox(replace ? tr("Replace the saved IBAN?") : tr("Add another IBAN?"), [
          h("span", { style: "display:block" }, tr`Saved for ${vendor.name}: ${savedIbans.map(printIban).join(", ")}`),
          h("span", { style: "display:block" }, tr`New from this invoice: ${added.join(", ")}`),
          h("span", { style: "display:block;margin-top:10px" }, replace ? tr`${added[0]} becomes the default IBAN. ${removed}`
            : tr("The saved IBAN stays. Invoices with any of these IBANs then count as known.")),
          h("span", { style: "display:block;margin-top:10px" }, tr("Criminals send invoices with their own IBAN. Ask the vendor first, with a phone number or address that you already know and not one from this invoice.")),
          ownIban ? h("span", { style: "display:block;margin-top:10px" }, ownIban) : null,
        ], replace ? tr("Replace IBAN") : tr("Add IBAN"), save);
      }
      button.disabled = true;
      try { await save(); } catch (error) { fail(error); } finally { refresh(); }
    };
    element.replaceChildren(h("div", { class: "notice vendor-update" },
      other ? h("p", {}, trParts`${h("b", {}, savedIbans.length > 1 ? tr`This invoice shows another IBAN than those saved for ${vendor.name}.` : tr`This invoice shows another IBAN than the one saved for ${vendor.name}.`)} Check with the vendor before you pay.`) : null,
      vendor.vat_id && rows.some((row) => row.key === "vat_id") ? h("p", {}, tr`The VAT ID is different. Check that ${vendor.name} is the right vendor.`) : null,
      h("p", {}, tr`Details on this invoice that are missing or different for ${vendor.name}:`),
      rows.map(line),
      other ? h("label", { class: "small vendor-replace" }, trParts`${h("input", { type: "checkbox", "aria-label": tr("Replace the default IBAN"),
        onchange: (event) => { replace = event.target.checked; } })} The vendor no longer uses ${printIban(vendor.iban)}, so replace it`) : null,
      ownIban ? h("p", { class: "small" }, ownIban) : null,
      h("div", { class: "row" }, button)));
    refresh();
  };
  return { element, show };
}

function vendorBankAccountOptions(accounts, bank, invoice) {
  if (!accounts.length) return null;
  return h("details", { class: "vendor-lookup" }, h("summary", {}, tr("Copy bank details from invoice")),
    h("p", { class: "small muted" }, tr("Confirm that the account belongs to the vendor before copying.")),
    accounts.map((account) => h("div", { class: "row vendor-lookup-result" },
      h("div", {}, h("b", {}, account.payee || tr("Payee unavailable")),
        h("div", { class: "small" }, [account.iban, account.bic].filter(Boolean).join(" · ")),
        h("div", { class: "small muted" }, account.source)),
      account.evidence ? h("button", { "data-reads": true, class: "btn sm", onclick: () => paymentSource(invoice.doc, account.evidence, invoice.org, null, tr("Invoice account source")) }, tr`Page ${account.evidence.page}`) : null,
      h("button", { class: "btn sm", onclick: () => bank.copy(account) }, tr("Copy account")))));
}

// As the server does it: the name of a vendor counts more than another name of a merged one.
function vendorsNamed(vendors, name) {
  const wanted = plainText(name);
  if (!wanted) return [];
  const matches = vendors.filter((vendor) => plainText(vendor.name) === wanted);
  return matches.length ? matches : vendors.filter((vendor) => vendor.other_names?.some((other) => plainText(other) === wanted));
}

function inboxVendorPicker(doc, assign, detected) {
  const vendors = [...S.vendors].sort((a, b) => a.name.localeCompare(b.name));
  const current = vendors.find((vendor) => vendor.id === doc.vendor_id);
  const title = h("summary", {}, current?.name || tr("Choose vendor"));
  const suggestion = h("div", { class: "small muted", role: "status" });
  const results = h("div", { class: "vendor-options" });
  const search = inp("", { type: "search", placeholder: tr("Search vendors"), "aria-label": tr("Search vendors"), oninput: () => draw() });
  let suggested;
  const choose = async (event, assignment) => {
    const button = event.currentTarget;
    button.disabled = true;
    try { await assign(assignment); } catch (error) { fail(error); }
    finally { button.disabled = false; }
  };
  const dropdown = h("details", { class: "vendor-picker" }, title,
    h("div", { class: "vendor-dropdown" }, search, results,
      h("button", { class: "btn sm", onclick: () => {
        dropdown.open = false;
        vendorForm({ detected: detected(), sender: doc.email?.from_address, assign });
      } }, tr("Create new vendor…")),
      current || doc.vendor_id ? h("button", { class: "btn sm ghost", onclick: (event) => choose(event, { action: "clear" }) }, tr("Clear assignment")) : null));
  const draw = () => {
    const query = search.value.trim().toLowerCase();
    const matches = vendors.filter((vendor) => [vendor.name, ...(vendor.other_names || [])].some((name) => name.toLowerCase().includes(query)));
    results.replaceChildren(...matches.map((vendor) => {
      const detail = vendor.contact_email || vendor.postal_address || vendor.sender_addresses?.[0] || vendor.domains?.[0];
      return h("button", { type: "button", class: "vendor-option", disabled: vendor.id === doc.vendor_id,
        onclick: (event) => choose(event, { action: "select", vendor_id: vendor.id }) },
        h("span", {}, vendor.name, vendor.id === suggested?.id ? tr(" · Suggested") : ""),
        detail ? h("span", { class: "small muted" }, detail) : null, registerSummary(vendor));
    }));
    if (!matches.length) results.append(h("div", { class: "small muted" }, tr("No matching vendors")));
  };
  dropdown.addEventListener("toggle", () => { if (dropdown.open) search.focus(); });
  dropdown.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && dropdown.open) {
      // In a window, the same key must not close it too.
      event.preventDefault();
      dropdown.open = false;
      title.focus();
    }
  });
  const selectedSource = h("div", { class: "invoice-source field-origin" });
  const suggest = (candidate, org, savedSource) => {
    selectedSource.replaceChildren(fieldSource(doc, savedSource, tr("Vendor"), org));
    const detectedName = candidate?.value || doc.vendor;
    if (!current) {
      const matches = vendorsNamed(vendors, detectedName);
      suggested = matches.length === 1 ? matches[0] : null;
      title.textContent = suggested ? tr`Confirm ${suggested.name}` : tr("Choose vendor");
    }
    const evidence = candidate?.evidence;
    suggestion.replaceChildren();
    const page = evidence ? h("button", { type: "button", class: "source-link", "aria-label": tr`Source for detected vendor, page ${evidence.page}`,
      "data-reads": true, onclick: () => paymentSource(doc, evidence, org, null, tr("Invoice source")) }, tr`Page ${evidence.page}`) : "";
    // The name is only worth a line if the field shows another one.
    if (detectedName && detectedName !== (current || suggested)?.name) {
      suggestion.append(tr`Detected vendor: ${detectedName}`, candidate?.ocr ? h("span", { class: "badge", "data-field-source": "ocr" }, tr("OCR")) : "", " ", page);
    } else if (!savedSource?.kind || !fieldSource(doc, savedSource, tr("Vendor"), org)) {
      selectedSource.replaceChildren(page);
    }
    draw();
  };
  suggest();
  return { suggest, title, element: field(tr("Vendor"), h("div", {},
    doc.metadata?.vendor_match_ambiguous ? h("p", { class: "notice small" }, tr("Multiple vendors match this invoice. Choose the correct vendor below.")) : null,
    dropdown, selectedSource, suggestion)), evidence: supplierReview(doc) };
}

const supplierTermsLink = (terms, label) => h("a", { href: terms.url, target: "_blank", rel: "noopener noreferrer" }, label);

function supplierTermsDialog(provider, label, accept, { note, pending, returnFocus } = {}) {
  const { terms } = provider;
  const confirmed = checkbox(tr("I have read the terms, and they permit our setup and use"), false);
  modal(tr`Service terms for ${provider.name}`, [
    h("p", { class: "terms-notice", dir: "auto" }, pluginText(terms.notice, provider)),
    h("p", {}, trParts`Terms: ${supplierTermsLink(terms, terms.url)}`),
    h("p", { class: "small muted" }, tr`Last checked by the package author on ${fmtDate(terms.checkedOn)}. The terms may have changed since then.`),
    h("p", {}, tr("Destinations that receive data:")),
    supplierDestinations(provider.host_capability) || h("p", { class: "small" }, tr("None. Lookups run inside BillCraft.")),
    note ? h("p", { class: "small muted" }, note) : null,
    confirmed,
  ], [{ label, pending, class: "primary", confirm: confirmed.input, onclick: accept }], false, null, { nativeDialog: true, returnFocus });
}

// The setup page of a data provider.
function supplierSetup(plugin) {
  const org = currentOrg;
  const wrap = h("div", { class: "content plugin-setup" }, h("p", { class: "muted" }, tr("Loading…")));
  // `entered` keeps unsaved activation choices when only the API key was saved.
  const draw = (provider, message, entered = {}) => {
    const charge = provider.capabilities.policy.charge;
    const capability = provider.host_capability;
    const simulated = !capability || capability.kind === "synthetic_receipt";
    const limit = charge ? inp(entered.limit ?? provider.monthly_limit ?? "", { type: "number", min: charge.maximum_minor, step: 1, "aria-label": tr("Monthly cap") }) : null;
    const caps = provider.capabilities;
    const approve = checkbox(!caps.company_search ? tr("Show results in invoice review") : caps.identifiers.length || caps.name_and_locality ? tr("Show results in invoice review and when adding vendors") : tr("Show results when adding vendors"), entered.approved ?? provider.active,
      caps.policy.reuse_seconds ? tr`BillCraft keeps VAT results in memory for up to ${Math.ceil(caps.policy.reuse_seconds / 3600)} h, only for this organization.` : caps.company_search ? tr("BillCraft stores only the vendor details that you save and their source.") : tr("BillCraft uses the results during the review and does not store them."));
    const approvedFields = entered.fields ?? provider.approved_fields;
    const matchFields = (caps.match_fields || []).map((item) => ({ field: item.field,
      box: checkbox(tr`Send the ${SUPPLIER_FIELDS[item.field]} for comparison`, approvedFields?.match_fields.includes(item.field) ?? false,
        tr`Only for sellers in ${item.jurisdictions.map(supplierCountry).join(", ")}.`) }));
    const requester = caps.requester_vat ? checkbox(tr("Send this organization's VAT number"), approvedFields?.requester_vat ?? false,
      tr("The provider can then return a reference for the request.")) : null;
    const fieldChoice = () => ({ match_fields: matchFields.filter(({ box }) => box.input.checked).map(({ field }) => field),
      requester_vat: !!requester?.input.checked });
    const status = setupStatus(message);
    const keyLabel = capability?.kind === "https" ? tr("Access token") : tr("API key");
    const keySaved = provider.credential_source === "saved";
    const key = provider.accepts_credential ? h("input", { type: "password", autocomplete: "new-password", "aria-label": keyLabel,
      placeholder: keySaved ? tr("Saved. Enter a new one to replace it.") : provider.credential_source === "server" ? tr("Provided by the server") : "" }) : null;
    const saveKey = async (credential) => {
      if (org !== currentOrg) return;
      if (credential === "") {
        status.textContent = tr`Enter the ${keyLabel}.`;
        return;
      }
      try {
        const updated = await api("PUT", `/api/supplier-providers/${encodeURIComponent(plugin.id)}/credential`,
          { package_revision: provider.package_revision, credential });
        if (org !== currentOrg) return;
        draw(updated, credential === null ? tr`The ${keyLabel} was removed` : tr`The ${keyLabel} was saved`, { approved: approve.input.checked, limit: limit?.value, fields: fieldChoice() });
      } catch (error) { status.textContent = error.message; }
    };
    const keyButton = (label, credential, kind = "") => h("button", { class: `btn ${kind}`, onclick: async (event) => {
      const target = event.currentTarget;
      target.disabled = true;
      try { await saveKey(credential()); } finally { target.disabled = false; }
    } }, label);
    const outdated = !provider.credential_outdated ? null : h("p", { class: "notice" },
      key ? tr`The provider's endpoints changed, so the saved ${keyLabel} is not used. Enter it again or remove it.`
        : tr("This provider no longer needs the saved credential."));
    const save = async (enabled) => {
      if (org !== currentOrg) return;
      if (enabled && key?.value.trim()) {
        status.textContent = tr`Save the ${keyLabel} first.`;
        return;
      }
      if (enabled && limit && !Number.isSafeInteger(Number(limit.value))) {
        status.textContent = tr("Enter a whole number of minor units.");
        return;
      }
      const configure = (terms) => api("PUT", `/api/supplier-providers/${encodeURIComponent(plugin.id)}`, {
        enabled, package_revision: provider.package_revision, allow_transient_evidence: approve.input.checked,
        monthly_limit: enabled && limit ? Number(limit.value) : null,
        ...(matchFields.length || requester ? { approved_fields: fieldChoice() } : {}), ...terms,
      });
      if (enabled && provider.terms && !provider.active) {
        // Settle everything else first, so accepting the terms is the last step.
        const missing = !approve.input.checked ? tr("Tick “Show results in invoice review” first.")
          : limit && Number(limit.value) < charge.maximum_minor ? tr`Enter a monthly cap of at least ${charge.maximum_minor} minor units.`
            : key && !provider.credential_source ? tr`Save the ${keyLabel} first.` : null;
        if (missing) { status.textContent = missing; return; }
        supplierTermsDialog({ ...provider, translations: plugin.definition?.translations }, tr("Accept and turn on"), async (close) => {
          if (org !== currentOrg) throw new Error(tr("The organization changed. Open the plugin settings again."));
          const updated = await configure({ accept_terms: true });
          // Closing returns focus to the button, which drawing then replaces.
          close();
          if (org === currentOrg) draw(updated, tr("The provider is on")).focus();
        });
        return;
      }
      try {
        const updated = await configure();
        if (org === currentOrg) draw(updated, !enabled ? tr("The provider is off") : provider.active ? tr("Saved") : tr("The provider is on"));
      } catch (error) { status.textContent = error.message; }
    };
    const reconcile = h("button", { class: "btn", onclick: async () => {
      if (org !== currentOrg) return;
      reconcile.disabled = true;
      try {
        const outcome = await api("POST", `/api/supplier-providers/${encodeURIComponent(plugin.id)}/reconcile`);
        if (org !== currentOrg) return;
        status.textContent = outcome.settled ? tr("The charge was reconciled.") : tr("A definitive charge outcome is unavailable.");
        if (outcome.settled) reconcile.remove();
      } catch (error) { status.textContent = SUPPLIER_STATUS[error.message] || error.message; }
      finally { reconcile.disabled = false; }
    } }, tr("Reconcile pending charge"));
    const button = (label, onclick, kind = "") => h("button", { class: `btn ${kind}`, onclick }, label);
    wrap.replaceChildren(...setupLayout({
      name: provider.name, website: plugin.homepage, description: pluginText(plugin.definition?.description, plugin.definition),
      meta: [tr("Data provider"), plugin.version ? tr`Version ${displayVersion(plugin.version)}` : null],
      state: providerState(provider),
      action: provider.active ? button(tr("Turn off"), () => save(false)) : null, status,
    },
    setupSection("connection", outdated,
      key ? field(keyLabel, key, tr("Used only for this organization and the requests below.")) : h("p", {}, tr("This provider needs no account.")),
      h("div", { class: "row" }, key ? keyButton(tr("Save"), () => key.value.trim(), "primary") : null,
        keySaved || (key && outdated) ? keyButton(tr`Remove ${keyLabel}`, () => null) : outdated ? keyButton(tr("Remove saved credential"), () => null) : null)),
    setupSection("requests", setupRequests(supplierRequests(capability)),
      provider.terms ? h("p", { class: "muted" }, provider.terms_accepted_at && provider.active ? tr`Terms accepted ${fmtTime(provider.terms_accepted_at)}. ` : "", supplierTermsLink(provider.terms, tr("Read the terms"))) : null),
    setupSection("options", approve,
      matchFields.length || requester ? h("fieldset", {}, h("legend", {}, tr("Optional details to send")), matchFields.map(({ box }) => box), requester) : null,
      limit ? field(simulated ? tr`Monthly cap (${charge.currency} minor units, simulated)` : tr`Monthly cap (${charge.currency} minor units)`, limit) : null,
      h("div", { class: "row" }, provider.active ? button(tr("Save options"), () => save(true)) : null, provider.pending_charge ? reconcile : null)),
    provider.active ? null : setupSection("enable", h("div", { class: "row" }, button(tr("Turn on"), () => save(true), "primary"))),
    managesPlugin(plugin) ? setupSection("remove", h("div", { class: "row" }, button(tr("Delete plugin"), () => deletePlugin(plugin), "danger"))) : null));
    return status;
  };
  api("GET", "/api/supplier-providers").then((providers) => {
    if (org !== currentOrg) return;
    const provider = providers.find((p) => p.id === plugin.id);
    if (provider) draw(provider);
    else wrap.replaceChildren(h("p", { class: "notice" }, tr("BillCraft cannot run this provider. Check for an update of the plugin.")));
  }, (error) => { if (org === currentOrg) wrap.replaceChildren(h("p", { class: "notice" }, error.message)); });
  return wrap;
}

const SUPPLIER_FIELDS = { legal_name: tr("legal name"), street: tr("street"), postal_code: tr("postal code"), city: tr("city"), company_type: tr("company type") };
function supplierCountry(code) {
  if (code === "XI") return tr("Northern Ireland");
  return new Intl.DisplayNames([language], { type: "region" }).of(code === "EL" ? "GR" : code);
}

const SUPPLIER_STATUS = {
  inactive: tr("The source reported an inactive or dormant trade. Continue with invoice evidence."),
  no_result: tr("No record returned. Continue with the invoice evidence."),
  ambiguous: tr("Multiple records returned. Compare each candidate."),
  not_checked: tr("The provider could not check this input. This does not mean the number is invalid. Compare it with the invoice."),
  vat_prefix_required: tr("Enter the VAT number with the prefix of the selected country, such as ATU12345678."),
  vat_number_unreadable: tr("The VAT number contains characters that cannot be part of one. Compare it with the invoice."),
  requester_vat_required: tr("Enter this organization's VAT number with its country prefix in the organization settings."),
  company_type_invalid: tr("Enter the official company type code for the selected country, such as ES-3."),
  match_field_invalid: tr("Shorten the details to compare, or remove line breaks."),
  unsupported_jurisdiction: tr("The provider does not cover this country."),
  retry_limit: tr("Several recent checks of this number got no answer. Try again in an hour."),
  repeat_limit: tr("This organization checked this number several times recently. Try again later."),
  unavailable: tr("The provider is unavailable. Continue with the invoice evidence."),
  service_error: tr("The provider could not complete the lookup. Continue with the invoice evidence."),
  provider_inactive: tr("Turn on this provider for the organization under Settings → Plugins."),
  provider_unavailable: tr("The installed provider is unavailable."),
  credential_scope_required: tr("Save the API key or access token for this provider under Settings → Plugins."),
  identifier_or_holder_required: tr("Enter the identifier and the required registered holder name."),
  supported_identifier_or_targeted_name_required: tr("Enter a supported identifier or a legal name and locality."),
  quota_reached: tr("The provider request limit was reached. Try again later."),
  provider_cooldown: tr("The provider requested a pause before another lookup."),
  spend_limit: tr("This lookup exceeds the organization's monthly cap."),
  duplicate_request: tr("This request was already submitted. Its evidence is no longer available. A new lookup may incur another charge."),
  identifier_lookup_required: tr("Check the identifier before starting a name search."),
  charge_pending: tr("The previous lookup may have incurred a charge. Reconcile it before trying again."),
  activation_changed: tr("The provider settings changed during the lookup."),
  invoice_changed: tr("The invoice date changed during the lookup."),
};

function supplierReview(doc) {
  const org = currentOrg;
  const content = h("div", {});
  const panel = h("details", { class: "vendor-lookup" }, h("summary", {}, tr("Supplier evidence")), content);
  panel.addEventListener("toggle", async () => {
    if (!panel.open || content.dataset.loaded || org !== currentOrg) return;
    content.textContent = tr("Loading supplier providers…");
    try {
      const providers = await api("GET", "/api/supplier-providers");
      if (!panel.open || org !== currentOrg) return;
      content.dataset.loaded = "true";
      draw(providers.filter(({ active, capabilities: caps }) => active && (caps.identifiers.length || caps.name_and_locality)));
    } catch (error) { content.textContent = error.message; }
  });
  function draw(providers) {
    if (!providers.length) {
      content.replaceChildren(h("p", { class: "small muted" }, tr("Turn on a data provider under Settings → Plugins to run a lookup.")));
      return;
    }
    const providerSelect = h("select", { "aria-label": tr("Supplier provider") }, providers.map((p) => h("option", { value: p.id }, p.name)));
    const form = h("div", {});
    content.replaceChildren(field(tr("Provider"), providerSelect), form);
    const drawForm = () => {
      const provider = providers.find((p) => p.id === providerSelect.value);
      const caps = provider.capabilities;
      const namespace = h("select", { "aria-label": tr("Identifier type") }, caps.identifiers.map((item) =>
        h("option", { value: item.namespace }, item.namespace.replaceAll("-", " "))));
      const identifier = inp("", { maxlength: 300, "aria-label": tr("Seller identifier") });
      const legalName = inp("", { maxlength: 300, "aria-label": tr("Legal name or holder") });
      const lookupHolder = inp("", { maxlength: 300, "aria-label": tr("Lookup holder name") });
      const holderField = h("div", {}, field(tr("Registered company name or holder surname for lookup"), lookupHolder));
      const syncHolder = () => {
        holderField.hidden = !caps.identifiers.find((item) => item.namespace === namespace.value)?.requires_holder;
      };
      namespace.addEventListener("change", syncHolder);
      syncHolder();
      const country = h("select", { "aria-label": tr("Seller country") }, caps.jurisdictions.map((code) =>
        h("option", { value: code }, `${supplierCountry(code)} (${code})`)));
      const locality = inp("", { maxlength: 300, "aria-label": tr("Locality") });
      const street = inp("", { maxlength: 300, "aria-label": tr("Street and number") });
      const postalCode = inp("", { maxlength: 300, "aria-label": tr("Postal code") });
      const companyType = inp("", { maxlength: 300, "aria-label": tr("Company type code"), placeholder: tr("ES-3") });
      // The wrappers can be hidden. Fields set their own display.
      const compared = Object.fromEntries([["street", tr("Street and number"), street], ["postal_code", tr("Postal code"), postalCode],
        ["city", caps.name_and_locality ? tr("Locality") : tr("City"), locality], ["company_type", tr("Company type code"), companyType]]
        .map(([name, label, input]) => [name, h("div", {}, field(label, input))]));
      const comparison = h("p", { class: "small muted" });
      const syncCountry = () => {
        const sent = caps.match_fields.filter((item) => provider.approved_fields.match_fields.includes(item.field)
          && item.jurisdictions.includes(country.value)).map((item) => item.field);
        for (const [name, element] of Object.entries(compared)) element.hidden = !sent.includes(name) && !(name === "city" && caps.name_and_locality);
        comparison.hidden = !sent.length;
        comparison.textContent = tr`If filled in, these details are sent for comparison: ${sent.map((name) => SUPPLIER_FIELDS[name]).join(", ")}.`;
      };
      country.addEventListener("change", syncCountry);
      syncCountry();
      const tradingName = inp("", { maxlength: 300, "aria-label": tr("Trading name") });
      const office = inp("", { maxlength: 300, "aria-label": tr("Registered office") });
      const branch = inp("", { maxlength: 300, "aria-label": tr("Branch address") });
      const tradeLocation = inp("", { maxlength: 300, "aria-label": tr("Trade location") });
      const result = h("div", { class: "small", "aria-live": "polite" });
      let busy = false;
      let previousRequest;
      const pendingKey = caps.policy.charge ? JSON.stringify(["supplier-lookup", org, doc.id, provider.id]) : null;
      const clear = () => result.replaceChildren();
      const lookup = async (fallbackAfter = null, refresh = false) => {
        if (busy || org !== currentOrg) return;
        busy = true;
        result.textContent = tr("Looking up supplier…");
        try {
          const pendingId = pendingKey ? sessionStorage.getItem(pendingKey) : null;
          const requestId = pendingId || Array.from(crypto.getRandomValues(new Uint8Array(16)),
            (byte) => byte.toString(16).padStart(2, "0")).join("");
          const seller = {
            jurisdiction: country.value, street: compared.street.hidden ? "" : street.value,
            postal_code: compared.postal_code.hidden ? "" : postalCode.value, company_type: compared.company_type.hidden ? "" : companyType.value,
            legal_name: legalName.value, locality: locality.value,
            lookup_holder: !holderField.hidden && lookupHolder.value.trim() ? lookupHolder.value : null,
            trading_name: tradingName.value, registered_office: office.value, branch: branch.value,
            trade_location: tradeLocation.value, identifier: identifier.value.trim() ? { namespace: namespace.value, value: identifier.value } : null,
          };
          const request = pendingId && previousRequest?.request_id === pendingId ? previousRequest
            : { provider_id: provider.id, request_id: requestId, fallback_after: fallbackAfter, refresh, seller };
          if (pendingKey) {
            sessionStorage.setItem(pendingKey, requestId);
            previousRequest = request;
          }
          const reply = await api("POST", `/api/documents/${encodeURIComponent(doc.id)}/supplier-lookup`, request);
          if (typeof reply?.status !== "string" || (!reply.reason && !Array.isArray(reply.candidates))) {
            throw new Error(tr("The supplier lookup response could not be read."));
          }
          if (pendingKey && sessionStorage.getItem(pendingKey) === requestId
            && (!reply.reason || reply.reason === "duplicate_request" || (!pendingId && reply.submitted === false && reply.reason !== "charge_pending"))) {
            sessionStorage.removeItem(pendingKey);
            previousRequest = undefined;
          } else if (pendingId && reply.submitted === false && reply.reason !== "charge_pending") {
            // Keep the request ID, but let the reviewer correct a rejected submission.
            previousRequest = undefined;
          }
          if (org !== currentOrg || !result.isConnected || result.textContent !== tr("Looking up supplier…")) return;
          if (request.seller !== seller && JSON.stringify(request.seller) !== JSON.stringify(seller) && !reply.reason) {
            result.textContent = tr("The previous lookup finished. Run a new lookup to compare the current seller fields.");
            return;
          }
          const status = SUPPLIER_STATUS[reply.reason || reply.status];
          result.replaceChildren(h("div", {}, status ? h("p", {}, status) : null,
            reply.retry_after_seconds ? h("p", {}, tr`Try again in ${reply.retry_after_seconds} seconds.`) : null,
            reply.vat ? supplierVat(reply) : null,
            ...(reply.candidates || []).map(supplierCandidate)));
          if (reply.reused) {
            result.append(h("button", { class: "btn sm", onclick: () => lookup(null, true) }, tr("Check again")));
          }
          if (reply.name_fallback) {
            result.append(h("button", { class: "btn sm", onclick: () => lookup(reply.name_fallback) }, tr("Search by legal name and locality")));
          }
          if (reply.reason === "charge_pending") {
            result.append(...reconcileCharge(provider, org, tr("Continue with invoice evidence.")));
          }
        } catch (error) { result.textContent = error.message; }
        finally { busy = false; }
      };
      for (const input of [country, namespace, identifier, legalName, lookupHolder, locality, street, postalCode, companyType, tradingName, office, branch, tradeLocation]) {
        input.addEventListener("input", clear);
      }
      form.replaceChildren(h("div", {},
        h("p", { class: "small muted" }, tr("Confirm the printed seller details before lookup.")),
        h("div", { class: "grid2" }, field(tr("Seller country"), country), field(tr("Identifier type"), namespace), field(tr("Seller identifier"), identifier),
          field(tr("Legal name or holder"), legalName), holderField, Object.values(compared)), comparison,
        h("details", {}, h("summary", {}, tr("Additional invoice fields to compare")),
          field(tr("Trading name"), tradingName), field(tr("Registered office"), office), field(tr("Branch address"), branch),
          field(tr("Trade location"), tradeLocation)),
        caps.policy.charge ? h("p", { class: "small muted" },
          provider.host_capability?.kind === "https" ? tr`Maximum per lookup ${caps.policy.charge.maximum_minor} ${caps.policy.charge.currency} minor units.` : tr`Maximum per lookup ${caps.policy.charge.maximum_minor} ${caps.policy.charge.currency} minor units (simulated).`) : null,
        h("button", { class: "btn sm", onclick: () => lookup() }, tr("Look up supplier")), result));
    };
    providerSelect.addEventListener("change", drawForm);
    drawForm();
  }
  return panel;
}

function reconcileCharge(provider, org, otherwise) {
  if (!may("plugins:approve")) return [h("p", {}, trParts`An administrator has to clear a pending charge first. ${otherwise}`)];
  const message = h("p", {});
  const reconcile = h("button", { class: "btn sm", onclick: async () => {
    if (org !== currentOrg) return;
    reconcile.disabled = true;
    try {
      const outcome = await api("POST", `/api/supplier-providers/${encodeURIComponent(provider.id)}/reconcile`);
      message.textContent = outcome.settled ? tr("The charge was reconciled. You can retry the lookup.") : tr`A definitive charge outcome is unavailable. ${otherwise}`;
      if (outcome.settled) reconcile.remove();
    } catch (error) { message.textContent = error.message; }
    finally { reconcile.disabled = false; }
  } }, tr("Reconcile pending charge"));
  return [reconcile, message];
}

const COMPANY_SEARCH_STATUS = {
  ...SUPPLIER_STATUS,
  no_result: tr("No company found. Check the name, or enter the vendor by hand."),
  inactive: tr("The company is no longer registered. You can enter the vendor by hand."),
  unavailable: tr("The company register is unavailable. You can enter the vendor by hand."),
  service_error: tr("The company register could not complete the search. You can enter the vendor by hand."),
  company_name_required: tr("Enter a company name."),
  duplicate_request: tr("This search was already sent. Search again."),
  company_search_unsupported: tr("This provider cannot search companies."),
};

// The value that a source returned for a field and that still applies.
const currentField = (candidate, name) => currentEntry(candidate, name)?.value.trim() || "";
function currentEntry(candidate, name) {
  const today = new Date().toISOString().slice(0, 10);
  return candidate.fields.find((entry) => entry.field === name && entry.origin === "returned"
    && ["jurisdiction", "namespace", "id"].every((key) => entry.provenance[key] === candidate.record[key])
    // Sources return placeholders such as "---" for details they withhold.
    && /[\p{L}\p{N}]/u.test(entry.value)
    && (!entry.effective_from || entry.effective_from <= today) && (!entry.effective_to || entry.effective_to >= today));
}

// Fills in the vendor form from a company that the user selects. Nothing is saved here.
// `register` is the `registerDetails` of the form.
function companySearch(inputs, register) {
  const org = currentOrg;
  const content = h("div", {});
  const panel = h("details", { class: "vendor-lookup" }, h("summary", {}, tr("Search company register")), content);
  panel.addEventListener("toggle", async () => {
    if (!panel.open || content.dataset.loaded || org !== currentOrg) return;
    content.textContent = tr("Loading…");
    try {
      const providers = (await api("GET", "/api/supplier-providers")).filter((provider) => provider.active && provider.capabilities.company_search);
      if (org !== currentOrg) return;
      content.dataset.loaded = "true";
      if (!providers.length) {
        content.replaceChildren(h("p", { class: "small muted" }, tr("Turn on a data provider that can search companies under Settings → Plugins. You can always enter the vendor by hand.")));
        return;
      }
      const choice = sel(providers[0].id, providers.map((provider) => [provider.id, provider.name]), { "aria-label": tr("Company register") });
      const form = h("div", {});
      const draw = () => form.replaceChildren(companySearchForm(providers.find((provider) => provider.id === choice.value), inputs, org, register));
      choice.addEventListener("change", draw);
      draw();
      content.replaceChildren(field(tr("Company register"), choice), form);
    } catch (error) { content.textContent = error.message; }
  });
  return panel;
}

function companySearchForm(provider, inputs, org, register) {
  const caps = provider.capabilities;
  const country = sel(caps.jurisdictions[0], caps.jurisdictions.map((code) => [code, `${supplierCountry(code)} (${code})`]), { "aria-label": tr("Company country") });
  const name = inp(inputs.name.value, { maxlength: 300, "aria-label": tr("Company name") });
  const locality = inp("", { maxlength: 300, "aria-label": tr("Company locality") });
  const result = h("div", { class: "small", "aria-live": "polite" });
  let busy = false;
  // Asks once for each click, because a request can count towards a quota or cost money.
  const ask = async (seller, waiting, show) => {
    if (busy || org !== currentOrg) return;
    busy = true;
    const buttons = [button, ...result.querySelectorAll("button")];
    for (const entry of buttons) entry.disabled = true;
    const status = h("p", {}, waiting);
    result.append(status);
    try {
      const request_id = Array.from(crypto.getRandomValues(new Uint8Array(16)), (byte) => byte.toString(16).padStart(2, "0")).join("");
      const reply = await api("POST", "/api/company-search", { provider_id: provider.id, request_id, fallback_after: null, seller: { jurisdiction: country.value, ...seller } });
      // Another register was chosen, or the form is gone.
      if (org !== currentOrg || !form.isConnected) return;
      status.remove();
      if (reply.candidates?.length) return show(reply);
      result.append(h("p", { role: "alert" }, COMPANY_SEARCH_STATUS[reply.reason || reply.status] || tr("The search failed.")));
      if (reply.retry_after_seconds) result.append(h("p", {}, tr`Try again in ${reply.retry_after_seconds} seconds.`));
      if (reply.reason === "charge_pending") result.append(...reconcileCharge(provider, org, tr("You can enter the vendor by hand.")));
    } catch (error) { status.textContent = error.message; }
    finally {
      busy = false;
      for (const entry of buttons) entry.disabled = false;
    }
  };
  const fill = (candidate) => {
    const { record } = candidate;
    const values = {};
    let retrieved_at;
    for (const [field, target] of [["legal_name", "name"], ["registered_office", "postal_address"]]) {
      const value = caps.company_search.save.includes(field) ? currentField(candidate, field) : "";
      if (!value) continue;
      values[target] = value;
      retrieved_at ||= currentEntry(candidate, field).retrieved_at;
    }
    const { source, jurisdiction, namespace, id } = record;
    register.fill({ source, jurisdiction, namespace, id, retrieved_at }, values);
    const filled = Object.keys(values).map((target) => REGISTER_FIELDS[target]);
    result.replaceChildren(h("p", { class: "notice" },
      filled.length ? tr`Filled in the ${listText(filled)}. Review the form before you save it.` : tr("The source gave no details that can be saved. Enter them by hand.")));
  };
  const query = () => JSON.stringify([country.value, name.value, locality.value]);
  const select = (candidate) => {
    const { jurisdiction, namespace, id } = candidate.record;
    const selectedFor = query();
    // A search result can be short or old, so read the current record where the source has one.
    const item = caps.identifiers.find((entry) => entry.namespace === namespace);
    if (!item) return fill(candidate);
    return ask({ jurisdiction, identifier: { namespace, value: id }, lookup_holder: item.requires_holder ? currentField(candidate, "legal_name") : null },
      tr("Loading the company…"), (reply) => {
        const same = reply.candidates.length === 1
          && ["jurisdiction", "namespace", "id"].every((key) => reply.candidates[0].record[key] === candidate.record[key]);
        // The person has moved on to another search, so the selection no longer counts.
        const problem = query() !== selectedFor ? tr("The search changed, so nothing was filled in. Search again, or select a company from the list.")
          : same ? null : tr("The source returned another company. Search again.");
        if (problem) result.append(h("p", { role: "alert" }, problem));
        else fill(reply.candidates[0]);
      });
  };
  const search = () => {
    // Enter works while the button is off. The message of the running request must stay.
    if (busy) return;
    result.replaceChildren();
    return ask({ legal_name: name.value, locality: locality.value }, tr("Searching…"), (reply) => result.replaceChildren(
      ...(reply.more ? [h("p", {}, tr("The source found more companies. Enter a longer name or a locality to see others."))] : []),
      ...reply.candidates.map((candidate) => {
        const { record } = candidate;
        const title = currentField(candidate, "legal_name") || candidate.fields.find((entry) => entry.field === "legal_name")?.value || record.id;
        return h("div", { class: "vendor-lookup-result row" }, h("div", { class: "grow" }, h("strong", {}, title),
          ["registered_office", "branch", "trade_location"].map((key) => currentField(candidate, key)).filter(Boolean).slice(0, 1).map((place) => h("div", {}, place)),
          h("div", { class: "muted" }, `${record.source} · ${record.namespace} ${record.id}`)),
        h("button", { class: "btn sm", "aria-label": tr`Select ${title}, ${record.id}`, onclick: () => select(candidate) }, tr("Select")));
      })));
  };
  const button = h("button", { class: "btn sm", onclick: search }, tr("Search"));
  for (const input of [name, locality]) input.addEventListener("keydown", (event) => {
    if (event.key === "Enter") { event.preventDefault(); search(); }
  });
  const charge = caps.policy.charge;
  const form = h("div", {},
    h("div", { class: "grid2" }, field(tr("Company name"), name), field(tr("Locality (optional)"), locality), caps.jurisdictions.length > 1 ? field(tr("Country"), country) : null),
    h("p", { class: "muted small" }, tr("Only these details are sent to the register."), charge ? tr` Each search and each selection can cost up to ${charge.maximum_minor} ${charge.currency} minor units.` : null),
    button, result);
  return form;
}

const REGISTER_FIELDS = { name: tr("name"), postal_address: tr("address") };
const registerChanges = (fields) => fields.length ? tr`Changed in BillCraft: ${fields.map((key) => REGISTER_FIELDS[key]).join(", ")}` : "";
const registerFields = (source) => Object.keys(REGISTER_FIELDS).filter((key) => source[key]);
const registerLabel = (source) => tr`Source of the ${listText(registerFields(source).map((key) => REGISTER_FIELDS[key]))}`;

// One line for lists. The vendor form shows the full source.
function registerSummary({ register_source: source }) {
  if (!source) return null;
  return h("div", { class: "small muted", title: source.source },
    [`${registerLabel(source)}: ${source.namespace} ${source.id}`, registerChanges(source.changed)].filter(Boolean).join(" · "));
}

// The register details in the vendor form: fills them in, shows their source, and follows the edits.
// The server decides on saving whether the values were replaced.
function registerDetails(inputs, source) {
  const note = h("div", { "aria-live": "polite" });
  // What the selections filled in, so that another one, from any register, leaves no parts of it.
  // An entry is `carried` if the person edited it and then selected a company without that detail.
  const filledIn = new Map();
  const beside = Object.fromEntries(Object.keys(REGISTER_FIELDS).map((key) => [key, h("div", { "aria-live": "polite" })]));
  let shown;
  const draw = () => {
    const changes = source ? registerChanges(registerFields(source).filter((key) => inputs[key].value.trim() !== source[key])) : "";
    // Screen readers announce every redraw, so typing alone must not cause one.
    const next = JSON.stringify([source, changes]);
    if (next === shown) return;
    shown = next;
    if (!source) return note.replaceChildren();
    note.replaceChildren(h("div", { class: "notice register-source" },
      h("div", {}, `${registerLabel(source)}: ${source.source}`),
      h("div", {}, tr`${source.namespace} ${source.id} · Looked up ${fmtDate(source.retrieved_at)}`),
      changes ? h("div", {}, h("strong", {}, changes), h("div", { class: "small" }, tr("When you save, the note goes away if the values were replaced completely."))) : null,
      h("button", { type: "button", class: "btn sm", onclick: () => { source = null; draw(); } }, tr("Remove note"))));
  };
  // An empty field needs no answer, but Undo can bring the value back, so its entry stays.
  const unresolved = (key) => !!filledIn.get(key)?.carried && !!inputs[key].value.trim();
  const settle = (key) => { filledIn.delete(key); warn(key); };
  // Only the person knows whether an edited value is their own or still that of the previous company.
  const warn = (key) => {
    const label = REGISTER_FIELDS[key];
    if (!unresolved(key)) return beside[key].replaceChildren();
    if (beside[key].childElementCount) return;
    beside[key].replaceChildren(h("div", { class: "notice register-source" },
      h("div", {}, tr`This ${label} was filled in from ${filledIn.get(key).from} and then edited. The company that you selected now has no ${label}. Clear it, unless you entered another one yourself.`),
      h("div", { class: "row" },
        h("button", { type: "button", class: "btn sm", onclick: () => { inputs[key].value = ""; settle(key); } }, tr`Clear ${label}`),
        h("button", { type: "button", class: "btn sm", onclick: () => settle(key) }, tr("I entered it myself")))));
  };
  const fill = (record, values) => {
    for (const [key, entry] of [...filledIn]) {
      // Undo does not bring back a value that a script cleared.
      if (inputs[key].value === entry.value) inputs[key].value = "";
      else if (!values[key]) {
        entry.carried = true;
        warn(key);
        continue;
      }
      settle(key);
    }
    for (const [key, value] of Object.entries(values)) {
      inputs[key].value = value;
      // The input can drop line breaks, which is not an edit by the user.
      filledIn.set(key, { value: inputs[key].value, from: `${record.namespace} ${record.id}` });
    }
    source = Object.keys(values).length ? { ...record, ...Object.fromEntries(Object.keys(values).map((key) => [key, inputs[key].value])) } : null;
    draw();
  };
  for (const key of Object.keys(REGISTER_FIELDS)) inputs[key].addEventListener("input", () => {
    warn(key);
    draw();
  });
  draw();
  return { note, beside, fill, source: () => source, unresolved: () => Object.keys(REGISTER_FIELDS).find(unresolved) };
}

const SUPPLIER_MATCH = { valid: tr("confirmed by the source"), invalid: tr("rejected by the source"), not_processed: tr("not compared by the source") };
const SUPPLIER_ASSESSMENT = { matching: tr("matching"), review: tr("differs, please review"), conflicting: tr("conflicting"), inconclusive: tr("inconclusive") };
const supplierAssessment = (assessment) => SUPPLIER_ASSESSMENT[assessment] || assessment;
const SUPPLIER_RECORDS = { legal_entity: tr("legal entity"), trade_registration: tr("trade registration"), vat_registration: tr("vat registration") };
const SUPPLIER_DETAILS = { identifier: tr("identifier"), legal_name: tr("legal name"), trading_name: tr("trading name"), registered_office: tr("registered office"), branch: tr("branch"), trade_location: tr("trade location") };

// VAT validity, compared details and returned details are separate answers.
function supplierVat({ vat, submitted_vat_number: number, reused }) {
  return h("div", {},
    h("p", {}, tr`VAT check · ${vat.validity === "valid" ? tr("valid") : tr("invalid")} · ${vat.registration.source} · ${fmtTime(vat.checked_at)}`),
    number && number.printed !== number.submitted ? h("p", {}, tr`Printed as ${number.printed} · Checked as ${number.submitted}`) : null,
    reused ? h("p", {}, tr("This is the result of an earlier lookup.")) : null,
    vat.request_reference ? h("p", {}, tr`Request reference ${vat.request_reference}`) : null,
    vat.as_of_lookup_date ? h("p", { class: "muted" }, tr("The result applies to the lookup date, not the invoice date. A valid number does not confirm the seller's name or address.")) : null,
    vat.matches.length ? h("div", {}, h("p", {}, tr("Submitted details")), h("ul", {}, vat.matches.map((item) =>
      h("li", {}, `${SUPPLIER_FIELDS[item.field]} · ${item.submitted} · ${SUPPLIER_MATCH[item.result]} · ${supplierAssessment(item.assessment)}`)))) : null,
    vat.respondent_observations.length ? h("div", {}, h("p", {}, tr("Details in the response")),
      h("ul", {}, vat.respondent_observations.map(supplierObservation))) : null);
}

function supplierCandidate(candidate) {
  const record = candidate.record;
  const holder = candidate.registered_holder;
  return h("div", { class: "vendor-lookup-result" },
    h("p", {}, `${record.source} · ${SUPPLIER_RECORDS[record.kind] || record.kind} · ${record.namespace} ${record.id}`),
    holder ? h("p", {}, tr`Registered holder reference reported by ${holder.source} · ${holder.namespace} ${holder.id}`) : null,
    h("ul", {}, candidate.fields.map(supplierObservation)));
}

function supplierObservation(field) {
  return h("li", {}, `${SUPPLIER_DETAILS[field.field] || field.field} · ${field.value}${field.origin === "echoed" ? tr(" · repeated from the request") : ""} · ${supplierAssessment(field.assessment)}`,
    h("div", { class: "muted" },
      [tr`Retrieved ${fmtTime(field.retrieved_at)}`, field.effective_from ? field.effective_to ? tr`Effective from ${field.effective_from} through ${field.effective_to}` : tr`Effective from ${field.effective_from}` : field.effective_to ? tr`Effective through ${field.effective_to}` : ""].filter(Boolean).join(" · ")));
}

/** What a person said about PDFs of this vendor. BillCraft uses it for the next ones. */
function mailDecisions(vendor) {
  const box = h("div");
  const draw = (decisions) => box.replaceChildren(...(decisions?.length ? [
    h("h4", {}, tr("Remembered decisions")),
    h("p", { class: "small muted" }, tr("You said that these PDFs are invoices. BillCraft treats similar ones from this vendor the same way.")),
    ...decisions.map((decision) => h("div", { class: "row mail-decision" },
      h("div", {}, h("div", {}, decision.document),
        h("div", { class: "small muted" }, [decision.heading && tr`Heading “${decision.heading}”`, decision.file && tr`File name “${decision.file}”`, fmtDate(decision.created_at)].filter(Boolean).join(" · "))),
      h("button", { type: "button", class: "btn sm", "aria-label": tr`Remove the decision about ${decision.document}`, onclick: async () => {
        try { await api("DELETE", `/api/vendors/${vendor.id}/mail-decisions/${decision.id}`); } catch (error) { return fail(error); }
        vendor.mail_decisions = vendor.mail_decisions.filter((known) => known !== decision);
        draw(vendor.mail_decisions);
        await reload("docs").catch(fail);
      } }, tr("Remove")))),
  ] : []));
  draw(vendor.mail_decisions);
  return box;
}

const PLACED_FIELDS = { invoice_id: tr("Invoice ID"), date: tr("Date"), amount: tr("Invoice total"), currency: tr("Currency"), due_date: tr("Due date"),
  subtotal: tr("Subtotal"), service_start: tr("Service from"), service_end: tr("Service through") };
function placeText({ anchor, place }) {
  const [side, count] = typeof place === "string" ? [place] : Object.entries(place)[0];
  switch (side) {
    case "behind": return tr`Behind “${anchor}”`;
    case "right": return tr`To the right of “${anchor}”`;
    case "below": return trn(count, "1 line below “{1}”", "{0} lines below “{1}”", count, anchor);
    default: return trn(count, "1 line above “{1}”", "{0} lines above “{1}”", count, anchor);
  }
}

/** Where BillCraft looks for values on the invoices of this vendor, learned from corrections. */
function vendorLayouts(vendor) {
  const box = h("div");
  const draw = () => {
    const layouts = (vendor.layouts || []).filter(({ rules }) => rules.length);
    box.replaceChildren(...(layouts.length ? [
      h("h4", {}, tr("Remembered places")),
      h("p", { class: "small muted" }, tr("You filled in these values yourself. BillCraft looks for them in the same place on the next invoices of this vendor. Bank details are never remembered.")),
      ...layouts.flatMap((layout) => [
        h("div", { class: "small muted" }, tr`Learned from ${layout.document} · ${fmtDate(layout.created_at)}`),
        ...layout.rules.map((rule) => h("div", { class: "row mail-decision" },
          h("div", {}, h("div", {}, PLACED_FIELDS[rule.field]), h("div", { class: "small muted" }, placeText(rule))),
          can("editor") ? h("button", { type: "button", class: "btn sm", "aria-label": tr`Remove the place of ${PLACED_FIELDS[rule.field]}`, onclick: async () => {
            try { await api("DELETE", `/api/vendors/${vendor.id}/layouts/${layout.id}/${rule.field}`); } catch (error) { return fail(error); }
            layout.rules = layout.rules.filter((known) => known !== rule);
            draw();
          } }, tr("Remove")) : null)),
      ]),
    ] : []));
  };
  draw();
  return box;
}

const RHYTHMS = [["automatic", tr("Automatic, from the invoice dates")], ["monthly", tr("Every month")], ["two_months", tr("Every two months")], ["quarterly", tr("Every three months")],
  ["half_yearly", tr("Every six months")], ["yearly", tr("Every year")], ["off", tr("No warning")]];

const PRICE_NOTICES = [["on", tr("Point out")], ["off", tr("Do not point out")]];

function vendorForm({ vendor, detected, sender, assign } = {}) {
  const sourceOrg = currentOrg;
  const data = vendor || detected?.fields || {};
  const labels = {
    name: tr("Vendor name"), contact_email: tr("Contact email"), website: tr("Website"),
    postal_address: tr("Postal address"), tax_id: tr("Tax ID"), vat_id: tr("VAT ID"),
    other_names: tr("Other names"), sender_addresses: tr("Exact sender addresses"), domains: tr("Email domains"),
  };
  const rhythm = vendor ? sel(vendor.rhythm || "automatic", RHYTHMS, { "aria-label": tr("Regular invoices") }) : null;
  const inputs = Object.fromEntries(Object.entries(labels).map(([key, label]) => {
    const value = Array.isArray(data[key]) ? data[key].join("\n") : data[key] || "";
    const attrs = { "aria-label": label };
    return [key, ["postal_address", "other_names", "sender_addresses", "domains"].includes(key)
      ? h("textarea", { ...attrs, rows: 2, value })
      : inp(value, { ...attrs, type: key === "contact_email" ? "email" : "text" })];
  }));
  const bank = vendorAccounts(data);
  if (rhythm) inputs.rhythm = rhythm;
  const price = vendor ? sel(vendor.price_notice || "on", PRICE_NOTICES, { "aria-label": tr("Much higher invoices") }) : null;
  if (price) inputs.price_notice = price;
  const usual = vendor ? sel(vendor.usual_payment || "", [["", tr("No default")], ...Object.entries(PAYMENT_METHODS)], { "aria-label": tr("Usually paid by") }) : null;
  if (usual) inputs.usual_payment = usual;
  const addresses = () => inputs.sender_addresses.value.split(/[,\n]+/).map((value) => value.trim()).filter(Boolean);
  const inputField = (key, hint) => field(labels[key], inputs[key], hint);
  const entered = () => {
    const payload = Object.fromEntries(Object.entries(inputs).map(([key, input]) => [key, input.value.trim()]));
    payload.sender_addresses = addresses();
    payload.other_names = payload.other_names.split("\n").map((value) => value.trim()).filter(Boolean);
    Object.assign(payload, bank.values());
    payload.domains = payload.domains.split(/[,\n]+/).map((value) => value.trim()).filter(Boolean);
    return payload;
  };
  const opened = entered();
  const register = registerDetails(inputs, vendor?.register_source);
  const body = [
    detected ? h("p", { class: "notice small" }, tr("Review the details copied from the invoice before creating the vendor.")) : null,
    // Beside invoice details, a register could mix the data of two companies.
    vendor || detected ? null : companySearch(inputs, register),
    register.note,
    inputField("name"),
    register.beside.name,
    h("div", { class: "grid2" }, inputField("contact_email"), inputField("website")),
    inputField("postal_address"),
    register.beside.postal_address,
    h("div", { class: "grid2" }, inputField("tax_id"), inputField("vat_id")),
    bank.element,
    detected ? vendorBankAccountOptions(detected.accounts, bank, detected) : null,
    vendor ? inputField("other_names", tr("Use one name per line. New invoices with one of these names belong to this vendor.")) : null,
    inputField("sender_addresses", tr("Use one address per line. Exact addresses take priority over domain rules.")),
    sender ? h("button", { class: "btn sm", onclick: () => {
      inputs.sender_addresses.value = [...new Set([...addresses(), sender])].join("\n");
    } }, tr`Use sender address · ${sender}`) : null,
    inputField("domains", tr("Use one domain per line. Shared domain matches go to Inbox review.")),
    rhythm ? field(tr("Regular invoices"), rhythm, tr("BillCraft lists an invoice under Open Issues when it does not arrive in time.")) : null,
    price ? field(tr("Much higher invoices"), price, tr("BillCraft compares each invoice with the earlier ones of the vendor.")) : null,
    usual ? field(tr("Usually paid by"), usual, tr("New invoices start with it if they say nothing clear. Saved invoices stay as they are.")) : null,
    vendor ? mailDecisions(vendor) : null,
    vendor ? vendorLayouts(vendor) : null,
  ];
  modal(vendor ? tr("Edit vendor") : tr("Add vendor"), body, [{
    label: assign ? tr("Create and assign") : tr("Save vendor"), class: "primary", onclick: async () => {
      if (currentOrg !== sourceOrg) throw new Error(tr("The organization changed. Open the vendor form again."));
      if (!inputs.contact_email.reportValidity()) throw new Error(tr("Enter a valid contact email."));
      const unresolved = register.unresolved();
      if (unresolved) {
        inputs[unresolved].focus();
        throw new Error(tr`Check the ${REGISTER_FIELDS[unresolved]}. It was filled in for the company that you selected before.`);
      }
      const payload = entered();
      if (vendor) {
        // The rest can have changed since the form was opened, for example in the ERP.
        const changed = Object.keys(opened).filter((key) => JSON.stringify(payload[key]) !== JSON.stringify(opened[key]));
        const account = ["iban", "bic", "other_accounts"];
        const sent = changed.some((key) => account.includes(key)) ? [...new Set([...changed, ...account])] : changed;
        for (const key of Object.keys(opened)) if (!sent.includes(key)) delete payload[key];
        payload.expected = Object.fromEntries(sent.map((key) => [key, vendor[key] || (Array.isArray(opened[key]) ? [] : "")]));
      }
      if (vendor) payload.remove_register_source = Boolean(vendor.register_source) && !register.source();
      else if (register.source()) payload.register_source = register.source();
      if (assign) {
        await assign({ action: "create", vendor: payload });
      } else {
        try { await api(vendor ? "PATCH" : "POST", vendor ? `/api/vendors/${vendor.id}` : "/api/vendors", payload); }
        catch (error) {
          // Opening the form again then shows the current details.
          if (vendor) await reload("vendors").then(renderInPlace, () => {});
          throw error;
        }
        toast(vendor ? tr("Vendor updated") : tr("Vendor added"));
        await reload("docs", "vendors");
        render();
      }
    },
  }], false, undefined, { nativeDialog: true });
}

const MERGE_LABELS = { name: tr("Name"), contact_email: tr("Contact email"), website: tr("Website"), postal_address: tr("Postal address"), tax_id: tr("Tax ID"), vat_id: tr("VAT ID"),
  bank: tr("Default bank account"), acceptance: tr("Email invoices"), rhythm: tr("Regular invoices"), price_notice: tr("Much higher invoices"), usual_payment: tr("Usually paid by") };
const ACCEPTANCE_LABELS = { manual_review: tr("Manual review"), auto_accepted: tr("Auto accepted"), ignored: tr("Ignored") };

// What a merge does apart from the details that the person chooses.
function mergeSummary({ keep, duplicate, invoices, pending, rules, disabled_rules: disabled, completes_mapping: completes }) {
  const addresses = [...(duplicate.sender_addresses || []), ...(duplicate.domains || [])];
  const ibans = new Set([keep, duplicate].flatMap(vendorIbans));
  return [
    [trn(invoices, "{0} invoice moves to {1}.", "{0} invoices move to {1}.", invoices, keep.name), pending ? trn(pending, "{0} of them is in the Inbox and will wait there for your review.", "{0} of them are in the Inbox and will wait there for your review.", pending) : ""].filter(Boolean).join(" "),
    addresses.length ? tr`Emails from ${addresses.join(", ")} will belong to it, too.` : null,
    ibans.size > 1 ? tr`All ${ibans.size} IBANs stay saved: ${[...ibans].map(printIban).join(", ")}. Remove one that is no longer valid under Edit afterwards.` : null,
    rules.length ? tr`These tagging rules move: ${rules.join(", ")}.` : null,
    disabled.length ? tr`These tagging rules test for both vendors and will be turned off: ${disabled.join(", ")}.` : null,
    completes ? tr("Only one of the vendors has an ERP vendor. It will count for all invoices, so accepted invoices that waited for one can be sent to the ERP.") : null,
    tr("Both names stay known, so new invoices with either name go to this vendor."),
  ].filter(Boolean);
}

// Merges a duplicate that the person selects into `vendor`, after they reviewed what differs.
function mergeVendors(vendor) {
  const org = currentOrg;
  const others = S.vendors.filter((other) => other.id !== vendor.id).sort((a, b) => a.name.localeCompare(b.name));
  const details = (other) => [other.name, other.vat_id || other.postal_address || other.contact_email || other.sender_addresses?.[0] || other.domains?.[0]].filter(Boolean).join(" · ");
  const result = h("div", { "aria-live": "polite" });
  const confirmed = checkbox(tr("I checked the details. A merge cannot be undone."), false);
  confirmed.hidden = true;
  let review = null, choices = {}, erp = {};
  const options = (name, label, sides, selected, choose) => h("fieldset", { class: "merge-choice" }, h("legend", {}, label),
    sides.map(([side, value, from]) => h("label", { class: "check" },
      h("input", { type: "radio", name, checked: side === selected, onchange: () => choose(side) }),
      h("div", {}, h("div", { class: "merge-value" }, value || tr("Empty")), value === from ? null : h("div", { class: "muted small" }, from)))));
  const shown = (field, values) => field === "acceptance" ? ACCEPTANCE_LABELS[values[0]]
    : field === "rhythm" ? new Map(RHYTHMS).get(values[0] || "automatic")
    : field === "price_notice" ? new Map(PRICE_NOTICES).get(values[0] || "on")
    : field === "usual_payment" ? PAYMENT_METHODS[values[0]] || tr("No default")
    : field === "bank" ? [printIban(values[0]), values[1]].filter(Boolean).join(" · ") : values[0];
  const draw = () => {
    const { keep, duplicate } = review;
    const sources = [keep, duplicate].map((side) => registerSummary(side));
    result.replaceChildren(
      ...review.differences.map(({ field: name, keep: mine, duplicate: other, fuller }) => {
        // The setting for emails then applies to those of both vendors, so only manual review is a default.
        const manual = mine[0] === "manual_review" ? "keep" : other[0] === "manual_review" ? "duplicate" : undefined;
        // A wrong way to pay can mean paying twice, so nobody gets one by accident.
        choices[name] = name === "acceptance" ? manual : fuller || (name === "usual_payment" ? undefined : "keep");
        return options(`merge-${name}`, MERGE_LABELS[name], [["keep", shown(name, mine), keep.name], ["duplicate", shown(name, other), duplicate.name]],
          choices[name], (side) => { choices[name] = side; });
      }),
      ...review.erp.map(({ key, erp: plugin, company, keep: mine, duplicate: other }, index) => options(`merge-erp-${index}`, tr`ERP vendor in ${company} (${plugin})`,
        [["keep", mine, keep.name], ["duplicate", other, duplicate.name]].map(([side, target, from]) =>
          [side, [target.label, target.id !== target.label && target.id, target.detail].filter(Boolean).join(" · "), from]),
        null, (side) => { erp[key] = side; })),
      review.erp.length ? h("p", { class: "small muted" }, tr("Invoices that were already sent stay linked to their ERP invoice. If their ERP vendor changes, ERP Sync shows it, and automatic sending updates drafts.")) : "",
      ...sources.filter(Boolean),
      h("ul", { class: "small" }, mergeSummary(review).map((line) => h("li", {}, line))));
  };
  const load = async () => {
    const id = picker.value;
    review = null; choices = {}; erp = {};
    confirmed.hidden = true;
    // Another duplicate needs its own confirmation.
    confirmed.input.checked = false;
    confirmed.input.dispatchEvent(new Event("change"));
    result.replaceChildren();
    if (!id) return;
    try {
      const reply = await api("GET", `/api/vendors/${vendor.id}/merge/${id}`);
      if (picker.value !== id || currentOrg !== org) return;
      review = reply;
      draw();
      confirmed.hidden = false;
    } catch (error) {
      if (picker.value === id) result.replaceChildren(h("p", { class: "notice small", role: "alert" }, error.message));
    }
  };
  const picker = sel("", [["", tr("Choose a vendor…")], ...others.map((other) => [other.id, details(other)])], { "aria-label": tr("Duplicate"), onchange: load });
  modal(tr`Merge into ${vendor.name}`, [
    h("p", {}, trParts`${h("b", {}, vendor.name)} stays. The duplicate is removed, and its invoices, tagging rules and email addresses move.`),
    field(tr("Duplicate"), picker), result, confirmed,
  ], [{ label: tr("Merge vendors"), class: "primary", pending: tr("Merging…"), confirm: confirmed.input, onclick: async () => {
    if (currentOrg !== org) throw new Error(tr("The organization changed. Open the merge again."));
    if (!review) throw new Error(tr("Choose the duplicate first."));
    if (review.erp.some(({ key }) => !erp[key])) throw new Error(tr("Choose which ERP vendor to keep."));
    const open = review.differences.find(({ field: name }) => !choices[name])?.field;
    if (open) throw new Error(open === "usual_payment" ? tr("Choose how the vendor is usually paid.") : tr("Choose what happens with email invoices."));
    const { version, duplicate } = review;
    let merged;
    // The details that were confirmed must not change while they are sent.
    result.inert = picker.disabled = confirmed.input.disabled = true;
    try {
      merged = await api("POST", `/api/vendors/${vendor.id}/merge/${duplicate.id}`, { version, choices, erp });
    } catch (error) {
      // Shows the vendors as they are now.
      if (error.status === 409) await load();
      throw error;
    } finally {
      result.inert = picker.disabled = confirmed.input.disabled = false;
    }
    toast(tr`${duplicate.name} was merged into ${merged.vendor.name}${disabledRulesNote(merged)}`);
    await reload("vendors", "docs", "rules", "state");
    render();
  } }], false, undefined, { nativeDialog: true });
}

function vendorsPage() {
  const search = inp("", { placeholder: tr("Search vendors"), style: "width:300px" });
  const table = h("div");
  const draw = () => {
    const q = search.value.toLowerCase();
    const vs = S.vendors.filter((v) => !q || [v.name, ...(v.other_names || [])].some((name) => name.toLowerCase().includes(q))).sort((a, b) => a.name.localeCompare(b.name));
    const docsByVendor = new Map();
    for (const doc of S.docs) {
      if (!doc.vendor_id || doc.deleted_at) continue;
      if (!docsByVendor.has(doc.vendor_id)) docsByVendor.set(doc.vendor_id, []);
      docsByVendor.get(doc.vendor_id).push(doc);
    }
    const groups = new Map([
      ["integration", [tr("Integration Vendors"), []]],
      ["email", [tr("Email Vendors"), []]],
      ["email integration", [tr("Email and Integration Vendors"), []]],
      ["", [tr("Other Vendors"), []]],
    ]);
    for (const vendor of vs) {
      const docs = docsByVendor.get(vendor.id) || [];
      const email = docs.some((doc) => doc.provider === "email") || vendor.domains?.length || vendor.sender_addresses?.length;
      const integration = docs.some((doc) => doc.provider !== "email" && doc.integration_id);
      const channels = [];
      if (email) channels.push("email");
      if (integration) channels.push("integration");
      groups.get(channels.join(" "))[1].push({ vendor, count: docs.length, channels });
    }
    const tbl = h("table", {}, h("thead", {}, h("tr", {}, h("th", {}, tr("Vendor")), h("th", {}, tr("Channel")), h("th", {}, tr("Acceptance")), h("th", { style: "text-align:right" }, tr("Invoices")), h("th", { style: "text-align:right" }, tr("Actions")))));
    const tb = h("tbody");
    for (const [title, list] of groups.values()) {
      if (!list.length) continue;
      tb.append(h("tr", {}, h("td", { colspan: 5, class: "small muted", style: "text-transform:uppercase;letter-spacing:.04em;font-weight:600" }, title)));
      for (const { vendor: v, count, channels } of list) {
        const acc = channels.includes("email") ? sel(v.acceptance, [["manual_review", tr("Manual review")], ["auto_accepted", tr("Auto accepted")], ["ignored", tr("Ignored")]], { disabled: !can("editor"), onchange: async (e) => { const result = await api("PATCH", `/api/vendors/${v.id}`, { acceptance: e.target.value }); if (e.target.value === "auto_accepted") autoAcceptTaken(v.name, result); else toast(tr("Vendor updated")); await reload("vendors", "docs", "state"); } }) : h("span", { class: "muted" }, "—");
        tb.append(h("tr", {}, h("td", {}, h("div", { class: "row" }, avatar(v.name, undefined, vendorWebsite(v)), h("div", {}, h("b", {}, v.name), h("div", { class: "small muted" }, [...(v.sender_addresses || []), ...(v.domains || [])].join(", ")), registerSummary(v)))),
          h("td", {}, channels.length ? h("div", { class: "row" }, channels.map((channel) => h("span", { class: "pill" }, channel === "email" ? tr("Email") : tr("Integration")))) : h("span", { class: "muted" }, "—")), h("td", {}, acc), h("td", { class: "num" }, count),
          h("td", {}, h("div", { class: "row", style: "justify-content:flex-end;flex-wrap:nowrap" },
            h("button", { class: "btn sm", onclick: () => goToInvoices({ vendor: v.id, integration: "" }) }, tr("Open ↗")),
            only("editor", h("button", { class: "btn sm ghost", onclick: () => vendorForm({ vendor: v }) }, tr("Edit"))),
            S.vendors.length > 1 && can("editor") ? h("button", { class: "btn sm ghost", "aria-label": tr`Merge a duplicate into ${v.name}`, onclick: () => mergeVendors(v) }, tr("Merge")) : null,
            only("editor", h("button", { class: "btn sm ghost danger", onclick: () => confirmBox(tr("Delete vendor"), tr`Delete ${v.name}? Its invoices stay.`, tr("Delete"), async () => { const r = await api("DELETE", `/api/vendors/${v.id}`); toast(tr`${v.name} has been deleted${disabledRulesNote(r)}`); await reload("vendors", "docs", "rules"); render(); }) }, tr("Delete")))))));
      }
    }
    tbl.append(tb);
    table.replaceChildren(vs.length ? h("div", { class: "rows", style: "padding:0;overflow:auto" }, tbl) : h("div", { class: "card empty" }, h("h3", {}, q ? tr("No vendors found") : tr("No vendors yet"))));
  };
  search.addEventListener("input", draw); draw();
  return h("main", { class: "main" },
    pageHead(tr("Vendors"), null, only("editor", h("button", { class: "btn primary", onclick: () => vendorForm() }, tr("Add vendor")))),
    h("div", { class: "page-body" }, h("div", { class: "row vendor-toolbar" }, search), table));
}

// ---------- export ----------
function exporterDefinitions() {
  return new Map(S.plugins.filter((p) => isExporter(p) && !p.replaced).map((p) => [p.definition.id, p.definition]));
}

function exportSettings() {
  const wrap = h("div", { class: "content", style: "max-width:900px" });
  wrap.append(h("h2", { style: "margin:0 0 4px" }, tr("One-time export")), h("div", { class: "muted", style: "margin-bottom:12px" }, tr("Download invoices as a ZIP and choose how files are named and organized.")),
    h("div", { class: "row" },
      h("button", { class: "btn primary", onclick: oneTimeExport }, icon("upload"), tr("Export")),
      h("button", { class: "btn", onclick: patternDialog }, icon("gear"), tr("Configure pattern"))),
    h("hr", { style: "border:0;border-top:1px dashed var(--border);margin:26px 0" }),
    h("h2", { style: "margin:0 0 4px" }, tr("Automatic export")), h("div", { class: "muted", style: "margin-bottom:12px" }, tr("Automatically export documents to a folder or accounting software.")));
  const box = h("div", { style: "display:grid;gap:10px" });
  const definitions = exporterDefinitions();
  const ids = new Set([...definitions.keys(), ...S.destinations.map((d) => d.exporter_id)]);
  if (!ids.size) {
    box.append(h("div", { class: "rows" }, rowItem(tr("Add an exporter"), tr("Install a plugin to set up automatic delivery."),
      h("a", { class: "btn primary", href: "#/settings/plugins/exporter" }, tr("Browse exporter plugins")))));
  }
  for (const id of ids) {
    const definition = definitions.get(id);
    const title = pluginText(definition?.name, definition) || id;
    const mine = S.destinations.filter((d) => d.exporter_id === id);
    box.append(h("div", { class: "rows" },
      h("div", { class: "rowi" }, icon("upload"), h("div", { class: "t" }, h("b", {}, title), h("div", { class: "d" }, definition ? pluginText(definition.description, definition) : tr("This exporter is not installed. New invoices wait until you install it."))),
        definition ? h("button", { class: "btn", onclick: () => newDestination(definition) }, icon("plus"), tr("Add destination"))
          : h("a", { class: "btn", href: pluginSearchPath("exporter", id) }, tr("Find exporter"))),
      mine.map((d) => {
        const sent = S.docs.filter((x) => x.exports?.[d.id]?.status === "completed").length;
        const failedIds = S.docs.filter((x) => !x.deleted_at && x.exports?.[d.id]?.status === "failed").map((x) => x.id);
        const tog = h("input", { type: "checkbox", role: "switch", checked: d.enabled, title: tr("On"), "aria-label": tr`Enable ${d.name || title}`, onchange: async (e) => { await api("PATCH", `/api/destinations/${d.id}`, { enabled: e.target.checked }); await refreshDestinations(); } });
        return h("div", { class: "rowi", style: "background:var(--muted)" }, h("span", { style: "width:18px" }),
          h("div", { class: "t" }, h("div", {}, d.name || title, d.booking ? h("span", { class: "pill", style: "margin-left:6px" }, tr("by booking month")) : d.manual_only ? h("span", { class: "pill", style: "margin-left:6px" }, tr("only when asked")) : null),
            h("div", { class: "d" }, d.booking ? d.booking.schedule && !d.booking.schedule.paused ? tr("Automatic monthly packages") : tr("Monthly packages") : tr`${sent} exported`, failedIds.length ? h("span", { style: "color:var(--red)" }, tr` · ${failedIds.length} failed`) : null, d.fields?.directoryPath ? ` · ${d.fields.directoryPath}` : d.fields?.url ? ` · ${d.fields.url}` : d.fields?.recipientEmail ? ` · ${d.fields.recipientEmail}` : ""),
            d.exporter_error ? h("div", { class: "plugin-incompatible" }, serverText(d.exporter_error)) : null),
          h("label", { class: "row small" }, tog, tr("On")),
          definition ? h("button", { class: "btn sm", onclick: async () => { try { const r = await api("POST", `/api/destinations/${d.id}/test`); toast(serverText(r.message)); } catch (e) { fail(e); } } }, tr("Test")) : null,
          definition && d.booking && d.enabled ? h("button", { class: "btn sm", onclick: () => bookingDialog(d) }, tr("Export month")) : null,
          definition && failedIds.length ? h("button", { class: "btn sm", onclick: () => exportDialog(failedIds, d.id) }, tr("Retry failed")) : null,
          definition ? h("button", { class: "btn sm", onclick: () => editDestination(d) }, tr("Settings")) : null,
          h("button", { class: "btn sm ghost danger", onclick: () => confirmBox(tr("Remove destination"), tr("Remove this destination?"), tr("Remove"), async () => { await api("DELETE", `/api/destinations/${d.id}`); await reload("destinations", "state"); render(); }) }, tr("Remove")));
      })));
  }
  wrap.append(box);
  return wrap;
}
async function downloadInvoices(ids) {
  await runInvoiceExport({ ids, for_zip: true });
}

function oneTimeExport() {
  const docs = S.docs.filter((d) => !d.deleted_at && d.status === "accepted");
  const periods = [...new Set(docs.map(periodKey))].filter(Boolean).sort().reverse();
  const p = sel("all", [["all", tr("All invoices")], ...periods.map((x) => [x, periodLabel(x)])]);
  modal(tr("One-time export"), [field(tr("Invoices"), p, tr("Files are named with the export pattern."))], [{ label: tr("Download ZIP"), class: "primary", onclick: async () => {
    const ids = docs.filter((d) => p.value === "all" || periodKey(d) === p.value).map((d) => d.id);
    if (!ids.length) throw new Error(tr("No invoices found for selected period."));
    await downloadInvoices(ids);
  } }]);
}
const exactMoney = (m) => m ? `${m.amount} ${m.currency}` : "–";

// One month of a destination by booking date: a preview of everything, then the export of exactly that.
function bookingDialog(d, chosen) {
  const org = currentOrg;
  const now = new Date(), last = new Date(now.getFullYear(), now.getMonth() - 1, 1);
  const month = h("input", { type: "month", value: chosen || `${last.getFullYear()}-${String(last.getMonth() + 1).padStart(2, "0")}`, placeholder: tr("YYYY-MM"), "aria-label": tr("Booking month") });
  const box = h("div", { "aria-live": "polite" });
  const past = h("div");
  const history = async (reply) => {
    try {
      const data = reply || await api("GET", `/api/booking-exports?destination_id=${encodeURIComponent(d.id)}`);
      past.replaceChildren(...bookingHistory(data, {
        open: (value) => { month.value = value; load(); },
        retry: async (value) => {
          try { history(await api("POST", "/api/booking-exports/retry", { destination_id: d.id, month: value })); } catch (error) { fail(error); }
        },
      }).filter(Boolean));
    } catch (error) { past.replaceChildren(h("p", { class: "notice" }, error.message)); }
  };
  let request = 0;
  const load = async () => {
    const current = ++request;
    box.replaceChildren(h("p", { class: "muted" }, tr("Loading…")));
    try {
      const report = await api("POST", "/api/booking-exports/preview", { destination_id: d.id, month: month.value });
      if (current === request) show(report);
    } catch (error) { if (current === request) box.replaceChildren(h("p", { class: "notice" }, error.message)); }
  };
  const show = (report, note) => box.replaceChildren(...bookingReport(report, note, deliver).filter(Boolean));
  const deliver = async (report, output, repeat) => {
    if (org !== currentOrg) throw new Error(tr("The organization changed. Open the export again."));
    const buttons = [...box.querySelectorAll("button")];
    buttons.forEach((button) => { button.disabled = true; });
    try {
      const response = await fetch(instancePath("/api/booking-exports"), {
        method: "POST", headers: { "Content-Type": "application/json", "X-Org": org },
        body: JSON.stringify({ destination_id: d.id, month: report.month, output, repeat, confirmation: report.validation_token }),
      });
      if (!response.ok) {
        const reply = await response.json().catch(() => ({}));
        if (reply.preview) { show(reply.preview, serverText(reply.error)); return; }
        throw new Error(serverText(reply.error) || tr("The export failed"));
      }
      if (output === "zip") {
        const url = URL.createObjectURL(await response.blob());
        h("a", { href: url, download: `${report.month}.zip` }).click();
        setTimeout(() => URL.revokeObjectURL(url), 60_000);
      } else toast(tr`${report.month} was saved to the folder`);
      await Promise.all([load(), history()]);
    } catch (error) { fail(error); }
    finally { buttons.forEach((button) => { button.disabled = false; }); }
  };
  month.addEventListener("change", load);
  modal(tr`Export month · ${d.name || tr("Folder")}`, [field(tr("Booking month"), month), box, past], [], true);
  load();
  history();
}

const BOOKING_JOB = {
  waiting: [tr("Waiting for data"), "warn"], running: [tr("Running"), "warn"], failed: [tr("Failed"), "warn"],
  needs_review: [tr("Needs your review"), "warn"], complete: [tr("Exported"), "on"], empty: [tr("Nothing was paid"), "on"],
};

// What was exported, what still waits, and what a person has to decide.
function bookingHistory(data, actions) {
  const { schedule, next, months } = data;
  if (!schedule && !months.length) return [];
  return [
    h("h3", {}, tr("History")),
    next ? h("p", { class: "small muted" }, tr`${next.month} is exported automatically on ${fmtDate(next.date)}.`) : null,
    schedule?.paused ? h("p", { class: "notice" }, tr("The automatic export is paused, because this installation was restored from a backup. Turn it on again in the settings of the destination.")) : null,
    months.length ? h("div", { class: "rows" }, months.map(({ month, job, changed, revisions }) => {
      const latest = revisions[0];
      const waits = job && !["complete", "empty"].includes(job.status);
      const [label, color] = changed ? [tr("Changed since the export"), "warn"]
        : job && (waits || !latest) ? BOOKING_JOB[job.status]
        : latest?.complete ? latest.incomplete.length ? [tr("Exported, incomplete"), "warn"] : [tr("Exported"), "on"] : [tr("Not finished"), "warn"];
      const problems = waits ? job.problems : latest?.incomplete || [];
      return h("div", { class: "rowi" }, h("div", { class: "t" },
        h("div", {}, h("b", {}, month), " ", h("span", { class: `pill ${color}` }, label)),
        problems.map((text) => h("div", { class: "small" }, serverText(text))),
        waits && job.next_attempt ? h("div", { class: "d" }, tr`Next check ${fmtTime(job.next_attempt)}`) : null,
        revisions.map((run) => h("div", { class: "d" }, trn(run.invoices, "Revision {0} · {1} · {2} invoice · {3} · run {4}", "Revision {0} · {1} · {2} invoices · {3} · run {4}", run.revision, fmtTime(run.created_at), run.invoices, run.folder ? tr("saved to the folder") : run.unknown_channel ? tr("folder or ZIP not recorded") : run.complete ? tr("downloaded as ZIP") : tr("not finished"), run.id)))),
      waits ? h("button", { class: "btn sm", onclick: () => actions.retry(month) }, tr("Try again now")) : null,
      h("button", { class: "btn sm", onclick: () => actions.open(month) }, tr("Open month")));
    })) : null,
  ];
}

function bookingReport(report, note, deliver) {
  const who = (x) => [h("b", {}, x.vendor || tr("Unknown Vendor")), " ", x.invoice_number || fmtDate(x.invoice_date), x.kind === "credit_note" ? h("span", { class: "pill", style: "margin-left:6px" }, tr("Credit note")) : null];
  const reasons = (title, rows, open) => rows.length ? h("details", { open }, h("summary", {}, `${title} (${rows.length})`),
    h("ul", {}, rows.map((x) => h("li", {}, who(x), h("span", { class: "muted" }, ` · ${serverText(x.reason)}`))))) : null;
  const attention = report.blocked;
  const changes = { added: tr("new"), changed: tr("changed") };
  const previous = report.previous;
  const correction = report.change === "correction";
  const button = (label, output, repeat, main) => h("button", { class: "btn" + (main ? " primary" : ""), onclick: () => deliver(report, output, repeat) }, label);
  const [toFolder, asZip] = correction ? [tr("Export correction to folder"), tr("Export correction as ZIP")]
    : report.change === "none" ? [tr("Repeat to folder"), tr("Repeat as ZIP")]
    : report.incomplete.length ? [tr("Export incomplete month to folder"), tr("Export incomplete month as ZIP")] : [tr("Export to folder"), tr("Export as ZIP")];
  return [
    note ? h("p", { class: "notice", role: "alert" }, note) : null,
    previous ? h("p", { class: "small muted" }, previous.complete ? tr`Revision ${previous.revision} from ${fmtTime(previous.created_at)}.` : tr`Revision ${previous.revision} from ${fmtTime(previous.created_at)} was not finished.`, " ",
      correction ? tr("Something changed since. A correction adds new files with a new manifest. The earlier files stay.") : report.change === "none" ? tr("Nothing changed since.") : "") : null,
    report.incomplete.length ? h("div", { class: "notice" }, h("b", {}, tr("This month is incomplete.")), " ", tr("If you export it now, the manifest and the report say so."), h("ul", {}, report.incomplete.map((text) => h("li", {}, serverText(text))))) : null,
    h("p", {}, trn(report.items.length, "{0} invoice selected", "{0} invoices selected", report.items.length), report.totals.map((t) => h("span", { class: "pill", style: "margin-left:6px" }, `${t.tag}: ${t.amount} ${t.currency}`))),
    report.items.length ? h("div", { class: "rows", style: "padding:0;overflow:auto" }, h("table", {},
      h("thead", {}, h("tr", {}, h("th", {}, tr("Booked")), h("th", {}, tr("Invoice")), h("th", { style: "text-align:right" }, tr("Paid this month")), h("th", { style: "text-align:right" }, tr("Invoice total")), h("th", {}, tr("File")))),
      h("tbody", {}, report.items.map((x) => h("tr", {}, h("td", {}, [...new Set(x.payments.map((p) => p.booking_date))].map(fmtDate).join(", ")),
        h("td", {}, who(x), correction && changes[x.change] ? h("span", { class: "pill", style: "margin-left:6px" }, changes[x.change]) : null,
          x.other_months.length ? h("div", { class: "small muted" }, tr`Also paid in ${x.other_months.join(", ")}`) : null,
          x.shares?.length ? h("div", { class: "small muted" }, tr`Divided: ${x.shares.map((share) => `${share.tag.name} ${exactMoney(share.paid)}`).join(", ")}`) : null,
          x.missing_groups.length ? h("div", { class: "small muted" }, tr`Missing recommended tag: ${x.missing_groups.join(", ")}`) : null,
          x.notes.map((text) => h("div", { class: "small", style: "color:var(--red)" }, serverText(text)))),
        h("td", { class: "num" }, exactMoney(x.paid)), h("td", { class: "num" }, exactMoney(x.total)), h("td", { class: "small mono", style: "overflow-wrap:anywhere" }, x.path)))))) : null,
    reasons(tr("Blocked: not in the package until you fix them"), report.blocked, true),
    reasons(tr("Skipped"), report.skipped, false),
    reasons(tr("Left out by tag, and not mentioned in the package"), report.left_out, true),
    correction && report.obsolete.length ? h("details", {}, h("summary", {}, tr`Earlier files that no longer count (${report.obsolete.length})`), h("ul", {}, report.obsolete.map((x) => h("li", { class: "small mono" }, x.path, x.withheld ? h("span", { class: "muted" }, tr(" · not named in the package")) : null)))) : null,
    report.unknown_invoices ? h("p", { class: "small muted" }, trn(report.unknown_invoices, "The ERP has {0} more paid invoice or refunded credit note in this month that BillCraft does not have.", "The ERP has {0} more paid invoices or refunded credit notes in this month that BillCraft does not have.", report.unknown_invoices)) : null,
    h("div", { class: "row", style: "margin-top:12px" },
      report.exportable ? [button(toFolder, "folder", null, true), button(asZip, "zip", null)] : h("span", { class: "muted" }, tr("There is nothing to export for this month.")),
      correction ? button(tr`Repeat revision ${previous.revision} as ZIP`, "zip", previous.id) : null,
      attention.length ? h("button", { class: "btn", onclick: () => {
        document.querySelectorAll(".modal-back").forEach((m) => m.remove());
        showExportScope(attention.map((x) => ({ id: x.document, group_ids: x.groups.map((g) => g.id), groups: x.groups.map((g) => g.name) })));
      } }, tr("Open blocked invoices")) : null),
  ];
}
// Organization and custom folder patterns use the same group picker and server preview.
function patternEditor(sub, file, byBooking = () => false) {
  const preview = h("div", { class: "mono", style: "padding:8px 10px;background:var(--muted);border-radius:6px;border:1px solid var(--border);overflow-wrap:anywhere" }, "…");
  const sample = h("div", { class: "small muted" });
  let revision = 0;
  const update = async () => {
    const current = ++revision;
    try {
      const result = await api("POST", "/api/export/preview", { sub_path_pattern: sub.value, file_pattern: file.value, booking: byBooking() });
      if (current !== revision) return;
      preview.textContent = result.path;
      sample.textContent = result.sample_invoice ? tr("Preview uses an existing invoice and its effective tags.") : tr("Example invoice. Unassigned groups use the Unassigned folder.");
    } catch (e) { if (current === revision) { preview.textContent = e.message; sample.textContent = ""; } }
  };
  sub.addEventListener("input", update); file.addEventListener("input", update); update();
  const group = sel("", [["", tr("Choose a tag group…")], ...S.tags.groups.map((g) => [g.id, g.name])], { "aria-label": tr("Tag group for folder") });
  group.addEventListener("change", () => {
    if (!group.value) return;
    sub.value = (sub.value ? sub.value.replace(/\/$/, "") + "/" : "") + `{{groups.${group.value}}}`;
    group.value = ""; update(); sub.focus();
  });
  return [h("div", { class: "grid2" }, field(tr("Folder pattern"), sub), field(tr("File name pattern"), file)),
    S.tags.groups.length ? field(tr("Add a group folder"), group, tr("Uses the invoice's effective tag. Missing permitted assignments use Unassigned. Existing exported files stay in place.")) : h("p", { class: "muted small" }, tr("Create tag groups in Settings → Tags to file invoices by classification.")),
    h("div", { class: "small muted", style: "margin-bottom:10px" }, tr("Available variables: {{vendor}}, {{invoiceId}}, {{documentId}}, {{year}}, {{month}}, {{day}}, {{quarter}}, {{amount}}, {{currency}}, {{type}}. Only by bank booking month: {{bookingDate}}, {{bookingPeriod}}, {{bookingYear}}, {{bookingMonth}}, {{bookingDay}}, {{paidAmount}}")),
    field(tr("Example"), preview), sample];
}

function patternDialog() {
  const org = S.orgs.find((o) => o.id === currentOrg) || { export_pattern: {} };
  const p = org.export_pattern || {};
  const sub = inp(p.sub_path_pattern, { placeholder: "{{vendor}}" }), file = inp(p.file_pattern, { placeholder: "{{invoiceId}}" });
  modal(tr("Export pattern"), patternEditor(sub, file),
    [{ label: tr("Save Export Pattern"), class: "primary", onclick: async () => { await api("PATCH", `/api/orgs/${org.id}`, { export_pattern: { sub_path_pattern: sub.value, file_pattern: file.value } }); toast(tr("Export pattern saved")); await reload("orgs"); } }]);
}
function editDestination(d, isNew) {
  const name = inp(d.name);
  const inputs = {};
  const definition = exporterDefinitions().get(d.exporter_id);
  const fields = (definition?.fields || []).map((field) => ({ ...field, label: pluginText(field.label, definition), hint: pluginText(field.hint, definition) }));
  const fieldEls = fields.filter((f) => f.type !== "folder_pattern").map(({key: k, label, type, hint}) => {
    const v = d.fields?.[k];
    if (type === "bool") { const hidden = v === "********", c = checkbox(label, !hidden && !!v, hint, true);
      let changed = false;
      c.input.addEventListener("change", () => { changed = true; });
      inputs[k] = () => (hidden && !changed ? undefined : c.input.checked);
      return c;
    }
    if (type === "headers") {
      const ta = h("textarea", { style: "min-height:60px", class: "mono", "aria-label": label });
      const clear = Object.keys(v || {}).length ? checkbox(tr("Clear saved headers"), false) : null;
      inputs[k] = () => {
        if (clear?.input.checked) return {};
        if (!ta.value.trim()) return undefined;
        return Object.fromEntries(ta.value.split("\n").filter((line) => line.trim()).map((line) => {
          const colon = line.indexOf(":");
          if (colon < 1) throw new Error(tr("Enter each header as Name: Value."));
          return [line.slice(0, colon).trim(), line.slice(colon + 1).trim()];
        }));
      };
      return h("div", {}, field(label, ta, hint), clear);
    }
    const saved = (type === "password" && !!v) || v === "********";
    const el = h("input", { type: type === "password" || type === "number" ? type : "text",
      value: saved ? "" : v ?? "", placeholder: saved ? tr("Saved") : undefined, autocomplete: "off", "aria-label": label });
    const clear = type === "password" && saved ? checkbox(tr`Clear saved ${midSentence(label)}`, false) : null;
    inputs[k] = () => type === "number" && !(saved && !el.value) ? (el.value === "" ? null : Number(el.value))
      : clear?.input.checked ? "" : saved && !el.value ? undefined : el.value;
    const input = field(label, type === "password" ? secretField(el) : el, hint);
    return clear ? h("div", {}, input, clear) : input;
  });
  let patternEls = [], bookingEls = [], booking = () => undefined;
  const invoiceOnly = h("div", {});
  if (fields.some((f) => f.type === "folder_pattern")) {
    const mode = sel(d.fields?.patternMode || "inherit", [["inherit", tr("Same as organization default")], ["custom", tr("Custom pattern")]]);
    const sp = inp(d.fields?.subPathPattern || "", { placeholder: "{{year}}/{{month}}" }), fp = inp(d.fields?.filePattern || "", { placeholder: "{{vendor}}-{{invoiceId}}" });
    inputs.patternMode = () => mode.value; inputs.subPathPattern = () => sp.value; inputs.filePattern = () => fp.value;
    const basis = sel(d.booking ? "booking" : "invoice", [["invoice", tr("Invoice date")], ["booking", tr("Bank booking month")]]);
    const byBooking = () => basis.value === "booking";
    const group = sel(d.booking?.group || "", [["", tr("Choose a tag group…")], ...S.tags.groups.map((g) => [g.id, g.name])]);
    // Tags that stay out of the ERP are private, so a new export leaves them out until a person decides.
    const left = S.tags.tags.map((t) => { const c = checkbox(t.name, d.booking ? (d.booking.excluded_tags || []).includes(t.id) : !!t.exclude_from_erp); c.key = t.id; return c; });
    const plan = d.booking?.schedule;
    const automatic = checkbox(tr("Export every month automatically"), !!plan && !plan.paused, tr("Starts with the current month. BillCraft writes to the folder only if the month is complete, and never sends a correction by itself."), true);
    const day = inp(String(plan?.day ?? 5), { type: "number", min: 1, max: 28 }), grace = inp(String(plan?.grace_days ?? 10), { type: "number", min: 0, max: 60 });
    const timing = h("div", { class: "grid2" }, field(tr("Day of the next month"), day, tr("From 1 to 28.")), field(tr("Days to wait for missing data"), grace, tr("After that, the month needs your review.")));
    const drawTiming = () => { timing.hidden = !automatic.input.checked; };
    automatic.input.addEventListener("change", drawTiming);
    drawTiming();
    const settings = h("div", {},
      h("p", { class: "small muted" }, tr("You export whole months with Export month. Each month folder has the invoices that the bank paid in it, a manifest and a report. The dates come from the ERP bank data.")),
      field(tr("Folders and totals by"), group, tr("Every invoice needs exactly one tag of this group.")),
      left.length ? field(tr("Leave out invoices tagged"), h("div", { class: "grid2" }, left), tr("For example private invoices in the package for your tax adviser. The manifest and the report do not mention them.")) : null,
      automatic, timing);
    const custom = h("div", {}, patternEditor(sp, fp, byBooking));
    const draw = () => {
      settings.hidden = !byBooking(); invoiceOnly.hidden = byBooking();
      mode.options[0].textContent = byBooking() ? tr("Tag, then booking date, vendor and paid amount") : tr("Same as organization default");
      sp.placeholder = byBooking() ? "{{vendor}}" : "{{year}}/{{month}}";
      fp.placeholder = byBooking() ? "{{bookingDate}}_{{vendor}}_{{paidAmount}}" : "{{vendor}}-{{invoiceId}}";
    };
    basis.addEventListener("change", () => { draw(); sp.dispatchEvent(new Event("input")); });
    draw();
    booking = () => {
      if (!byBooking()) return d.booking ? null : undefined;
      if (!group.value) throw new Error(tr("Choose a tag group for the folders."));
      return { group: group.value, excluded_tags: left.filter((t) => t.input.checked).map((t) => t.key),
        // Without a choice, a paused schedule stays as it is.
        schedule: automatic.input.checked ? { day: Number(day.value), grace_days: Number(grace.value) } : plan?.paused ? undefined : null };
    };
    bookingEls = [field(tr("Organize by"), basis), settings];
    custom.hidden = mode.value !== "custom";
    mode.addEventListener("change", () => { custom.hidden = mode.value !== "custom"; });
    patternEls = [field(tr("Export pattern"), mode), custom];
  }
  const collectFields = () => Object.fromEntries(Object.entries(inputs).map(([k, fn]) => [k, fn()]));
  // Settings that nobody changed are not sent, because the server may not be able to read all of them.
  const before = isNew ? {} : collectFields();
  // An exporter update can add a required checkbox, which must then be sent.
  for (const f of fields) if (f.required && d.fields?.[f.key] == null) delete before[f.key];
  const bookingState = () => { try { return JSON.stringify(booking()); } catch { return null; } };
  const bookingBefore = bookingState();
  const changedBooking = () => (!isNew && bookingState() !== null && bookingState() === bookingBefore ? undefined : booking());
  const changedFields = () => Object.fromEntries(Object.entries(collectFields()).filter(([k, v]) => isNew || JSON.stringify(v) !== JSON.stringify(before[k])));
  const manual = checkbox(tr("Only export when I ask"), d.manual_only, tr("Otherwise every new accepted invoice is sent automatically."), true);
  const start = h("input", { type: "date", value: d.start_date || "" });
  const types = Object.entries(TYPE_LABELS).map(([k, l]) => { const c = checkbox(l, (d.document_types || []).includes(k)); c.key = k; return c; });
  invoiceOnly.append(manual, field(tr("Only documents from"), start, tr("Empty: all documents.")));
  const body = () => ({ type: d.type, exporter_version: definition?.version, fields: changedFields() });
  const secret = fields.some((f) => ["password", "headers"].includes(f.type) || d.fields?.[f.key] === MASK);
  const gate = testGate(() => (secret && !isEmpty(changedFields()) ? changedFields() : null),
    async () => serverText((await api("POST", "/api/destinations/test", { ...body(), ...(isNew ? {} : { id: d.id }) })).message));
  modal(isNew ? tr`Add ${d.name}` : tr`${d.name || d.type} settings`, [definition?.hostCapability?.kind === "mail" ? mailServerNotice() : null, field(tr("Name"), name), fieldEls, bookingEls, patternEls,
      d.exporter_error ? h("div", { class: "notice" }, serverText(d.exporter_error)) : null, exporterAccess(definition?.hostCapability, fields),
      invoiceOnly, field(tr("Document types"), h("div", { class: "grid2" }, types), tr("None selected: all types except Other."))],
    [{ label: tr("Test"), keep: true, onclick: () => gate.test() },
    { label: tr("Save"), class: "primary", gate, onclick: async () => {
      const wanted = { ...body(), name: name.value, manual_only: manual.input.checked, start_date: start.value, document_types: types.filter((t) => t.input.checked).map((t) => t.key), booking: changedBooking() };
      if (isNew) await api("POST", "/api/destinations", { ...wanted, enabled: true }); else await api("PATCH", `/api/destinations/${d.id}`, wanted);
      toast(tr("Saved")); await reload("destinations", "state"); render();
    } }], true);
}

// ---------- integrations ----------
function newEmailIntegration() {
  document.querySelectorAll(".menu").forEach((m) => m.remove());
  integrationDialog({ kind: "email", name: tr("Email"), in_run_all: true, email: { imap_server: "", imap_port: 993, tls: true, username: "", password: "", mailboxes: ["INBOX"], start_date: "", recipients: [] }, credentials: {}, config: {} });
}
function newTestIntegration() {
  document.querySelectorAll(".menu").forEach((m) => m.remove());
  integrationDialog({ kind: "test", name: tr("Test invoices"), in_run_all: false, credentials: {}, config: {} });
}
function newPluginIntegration(p) {
  document.querySelectorAll(".menu").forEach((m) => m.remove());
  integrationDialog({ kind: "plugin", plugin_id: p.id, name: p.name, in_run_all: true, credentials: {}, config: {} });
}
function testInvoicesForm(config) {
  const c = { language: "mixed", files: "text", arrival: "inbox", content: "single", count: 5, credit_notes: true, months: 12, missing: false, twice: false, expensive: false, allow_export: false, ...config };
  const number = (value, max, min) => h("input", { type: "number", value, min, max });
  const f = {
    content: sel(c.content, [["single", tr("Single invoices from different suppliers")], ["series", tr("A monthly series from one supplier")]]),
    language: sel(c.language, [["mixed", tr("German and English")], ["de", tr("German")], ["en", tr("English")]]),
    files: sel(c.files, [["text", tr("PDF with text")], ["scan", tr("Scans, only a picture of the page")], ["e_invoice", tr("PDF with e-invoice data (like ZUGFeRD)")], ["xml", tr("E-invoices as XML (like XRechnung)")], ["mixed", tr("A mix of all")]]),
    arrival: sel(c.arrival, [["inbox", tr("In the Inbox, like emails")], ["accepted", tr("Accepted and complete, like from a website")]]),
    count: number(c.count, 50, 1), months: number(c.months, 36, 3),
    credit_notes: checkbox(tr("Include credit notes"), c.credit_notes, null, true),
    missing: checkbox(tr("Leave out the newest invoice"), c.missing, tr("The next invoice is at least two weeks late."), true),
    twice: checkbox(tr("Send one invoice twice"), c.twice, tr("The copy is a different file and arrives the other way: in the Inbox if the others are accepted, and accepted if they are in the Inbox."), true),
    expensive: checkbox(tr("Make the newest invoice expensive"), c.expensive, tr("It costs about two and a half times as much as the others."), true),
    allow_export: checkbox(tr("Allow exports and the ERP"), c.allow_export, tr("Off (recommended): the invoices stay in BillCraft. On: they are sent to your destinations and the ERP like real ones."), true),
  };
  const single = h("div", {}, field(tr("Invoices per run"), f.count, tr("1 to 50.")), f.credit_notes);
  const series = h("div", {}, field(tr("Months"), f.months, tr("3 to 36. Each run makes a new series.")), f.missing, f.twice, f.expensive);
  const show = () => { single.hidden = f.content.value !== "single"; series.hidden = !single.hidden; };
  f.content.addEventListener("change", show);
  show();
  const collect = () => ({ config: Object.fromEntries(Object.entries(f).map(([key, el]) => [key, el.input ? el.input.checked : el.type === "number" ? Number(el.value) : el.value])) });
  return [[
    h("p", { class: "muted small", style: "margin-top:0" }, tr("Random invoices from made-up suppliers, marked with TEST. If text recognition uses a paid service, it also reads them.")),
    field(tr("Make"), f.content), single, series,
    field(tr("Files"), f.files, tr("BillCraft needs text recognition (OCR) for scans. In a mix, a monthly series has one kind, chosen at random.")),
    h("div", { class: "grid2" }, field(tr("Language"), f.language), field(tr("They arrive"), f.arrival)), f.allow_export,
  ], collect];
}
const TEST_FIELDS = { type: tr("Type"), vendor: tr("Vendor"), invoice_id: tr("Invoice number"), date: tr("Date"), amount: tr("Total"), currency: tr("Currency"), subtotal: tr("Subtotal"), due_date: tr("Due date"), service_start: tr("First day of service"), service_end: tr("Last day of service"), credited_invoice: tr("Credited invoice"), iban: "IBAN" };
/** What BillCraft read in the test invoices, compared with what they say. */
const testComparisons = new Map();
function testInvoiceResults(i) {
  const panel = h("div", {});
  let shown = null;
  const draw = (found) => {
    // An unchanged list is left alone, so that a selection in it stays.
    if (shown === JSON.stringify(found)) return;
    shown = JSON.stringify(found);
    panel.replaceChildren(...testResultsContent(found).filter(Boolean));
  };
  const load = async () => {
    try {
      const found = await api("GET", `/api/integrations/${i.id}/test-invoices`);
      testComparisons.set(i.id, { found, at: Date.now() });
      draw(found);
    } catch (e) { panel.replaceChildren(h("div", { class: "notice" }, e.message)); }
  };
  // The page is drawn again every few seconds. The last result stays, so that it does not jump.
  const known = testComparisons.get(i.id);
  if (known) draw(known.found);
  else panel.append(h("div", { class: "muted" }, tr("Loading…")));
  // The text of new invoices is read some seconds after the run.
  const changing = S.state?.running || known?.found.invoices.some((row) => row.state === "waiting");
  if (!known || changing || Date.now() - known.at > 30000) load();
  return panel;
}
function testResultsContent({ invoices, total }) {
  if (!invoices.length) return [h("div", { class: "muted" }, tr("No test invoices yet. Click Start to make some."))];
  const right = (rows) => rows.filter((field) => field.correct).length;
  const all = invoices.flatMap((row) => row.fields);
  const text = (name, value) => name === "type" ? { invoice: tr("Invoice"), credit_note: tr("Credit note") }[value] || value : value;
  return [
    h("p", { style: "margin-top:0" }, all.length ? h("b", {}, tr`${right(all)} of ${all.length} values read correctly`) : tr("BillCraft has not read the invoices yet."),
      total > invoices.length ? h("span", { class: "muted" }, " ", tr`in the newest ${invoices.length} of ${total} invoices`) : null),
    h("div", { class: "rows" }, invoices.map((row) => {
      const wrong = row.fields.filter((field) => !field.correct);
      const state = { waiting: tr("Waiting for the text"), no_tool: tr("The PDF tools are missing") }[row.state] || tr`${right(row.fields)} of ${row.fields.length}`;
      return h("div", { class: "rowi" },
        h("div", { class: "t" }, h("div", {}, h("a", { href: `/api/documents/${row.id}/pdf`, target: "_blank" }, row.number), ` ${row.vendor} `, h("span", { class: "muted small" }, row.format === "xml" ? tr("XML e-invoice") : tr`Layout “${row.layout}”${{ scan: `, ${tr("scan")}`, e_invoice: `, ${tr("with e-invoice data")}` }[row.format] || ""}`)),
          wrong.map((field) => h("div", { class: "d" }, field.read ? tr`${TEST_FIELDS[field.field] || field.field}: read ${text(field.field, field.read)}, printed ${text(field.field, field.expected)}` : tr`${TEST_FIELDS[field.field] || field.field}: not found, printed ${text(field.field, field.expected)}`))),
        h("span", { class: `badge ${row.state !== "read" ? "" : wrong.length ? "amber" : "green"}` }, state));
    })),
  ];
}
// Form parts for an integration; returns [elements, collect(), the test of a mailbox].
function integrationForm(i, section) {
  if (i.kind === "test") return testInvoicesForm(i.config);
  const plugin = S.plugins.find((p) => p.id === i.plugin_id);
  const def = plugin?.definition || {};
  if (i.kind === "email") {
    const e = i.email || {};
    const f = {
      server: inp(e.imap_server, { placeholder: "imap.example.com" }), port: h("input", { type: "number", value: e.imap_port || 993 }),
      tls: checkbox(tr("Secure connection (TLS)"), e.tls !== false, null, true), user: inp(e.username, { placeholder: "you@example.com" }),
      pass: h("input", { type: "password", value: e.password || "", placeholder: tr("Password or app password"), "aria-label": tr("Password") }),
      boxes: inp((e.mailboxes || ["INBOX"]).join(", ")), start: h("input", { type: "date", value: e.start_date || "" }), rcpt: inp((e.recipients || []).join(", "), { placeholder: tr("optional") }),
    };
    const collect = () => ({ email: { imap_server: f.server.value.trim(), imap_port: Number(f.port.value) || 993, tls: f.tls.input.checked, username: f.user.value.trim(), password: f.pass.value,
      mailboxes: f.boxes.value.split(",").map((s) => s.trim()).filter(Boolean), start_date: f.start.value, recipients: f.rcpt.value.split(",").map((s) => s.trim()).filter(Boolean) } });
    const { mailboxes, start_date, recipients, ...saved } = collect().email;
    const before = JSON.stringify(saved);
    const preset = (server) => { f.server.value = server; f.port.value = 993; f.tls.input.checked = true; };
    return [[
      h("div", { class: "row", style: "margin-bottom:12px" }, h("span", { class: "muted small" }, tr("Presets:")),
        ...[["Gmail", "imap.gmail.com"], ["Outlook", "outlook.office365.com"], ["iCloud", "imap.mail.me.com"], ["GMX", "imap.gmx.net"]].map(([l, s]) => h("button", { class: "btn sm", onclick: () => preset(s) }, l))),
      h("div", { class: "grid2" }, field(tr("Mail server (IMAP)"), f.server), field(tr("Port"), f.port)), f.tls,
      h("div", { class: "grid2" }, field(tr("Username"), f.user), field(tr("Password"), secretField(f.pass), tr("Gmail and Outlook need an app password."))),
      field(tr("Mailboxes"), f.boxes, tr("Folders to look through, separated by commas.")),
      h("div", { class: "grid2" }, field(tr("Only emails since"), f.start, tr("Empty: the organization's Skip-before date, else the last 90 days.")), field(tr("Only emails to"), f.rcpt, tr("Addresses, separated by commas."))),
    ], collect, {
      tested: () => { const { imap_server, imap_port, tls, username, password } = collect().email; return [imap_server, imap_port, tls, username, !!password]; },
      connection: () => {
        const { mailboxes, start_date, recipients, ...access } = collect().email;
        return access.password && (!i.id || JSON.stringify(access) !== before) ? access : null;
      },
      test: async () => {
        const found = await api("POST", "/api/email/test", { ...collect().email, integration: i.id });
        return tr`Connected. Mailboxes: ${found.mailboxes.slice(0, 8).join(", ")}`;
      },
    }];
  }
  const c = i.credentials || {};
  const user = inp(c.username, { autocomplete: "off" }), pass = h("input", { type: "password", value: c.password || "", autocomplete: "new-password", "aria-label": tr("Password") }), otp = inp(c.otp_secret || "", { placeholder: tr("Enter your TOTP secret") });
  const cfgInputs = {};
  const loadable = new Set(plugin?.option_keys || []);
  const cfgFields = Object.entries(def.configSchema || {}).filter(([, s]) => !s.hidden).map(([k, s]) => {
    const saved = (i.config || {})[k];
    // The plugin changed the type of a saved password. It stays until someone changes the setting.
    const hidden = saved === "********" && s.type !== "password";
    const v = (hidden ? null : saved) ?? s.default ?? "";
    const keepHidden = (el) => {
      if (!hidden) return el;
      const read = cfgInputs[k];
      let changed = false;
      for (const event of ["input", "change"]) el.addEventListener(event, () => { changed = true; });
      cfgInputs[k] = () => (changed ? read() : saved);
      return h("div", {}, el, h("div", { class: "muted small" }, tr("A hidden value is saved. Change this setting to replace it.")));
    };
    if (s.type === "boolean") { const el = checkbox(pluginText(s.title, def) || k, !!v, pluginText(s.description, def), true); cfgInputs[k] = () => el.input.checked; return keepHidden(el); }
    const found = (i.config_options || {})[k];
    const choices = found?.length ? configChoices(v, found) : s.options ? s.options.map((o) => [o.value, pluginText(o.label, def)]) : null;
    const el = choices ? sel(v, choices) : h("input", { type: s.type === "password" ? "password" : s.type === "number" ? "number" : "text", value: v, placeholder: s.example || "" });
    // Choices from the site are text (an ID like "t1" is not a number), so they are sent as is.
    cfgInputs[k] = () => (s.type === "number" && !found?.length ? Number(el.value) : el.value);
    let hint = pluginText(s.description, def);
    if (loadable.has(k)) {
      const note = !i.id ? tr("The choices are loaded from the site after the first sign-in.") : !found ? tr("Use “Load choices” to pick from your accounts on the site.") : !found.length ? tr`No choices were found on the site (${ago(i.config_options_at)}); enter the value yourself.` : trn(found.length, "{0} choice loaded from the site {1}.", "{0} choices loaded from the site {1}.", found.length, ago(i.config_options_at));
      hint = [hint, note].filter(Boolean).join(" ");
    }
    return keepHidden(field((pluginText(s.title, def) || k) + (s.required ? " *" : ""), el, hint));
  });
  if (i.id && loadable.size && cfgFields.length) {
    cfgFields.push(h("div", { class: "row", style: "margin-top:4px" }, h("button", { class: "btn sm", disabled: !!S.state?.running, title: tr("Open the site, sign in and list the values you can choose from"), onclick: () => loadChoices(i.id) }, icon("play"), tr("Load choices"))));
  }
  const autofill = [h("div", { class: "grid2" }, field(tr("Username or email"), user), field(tr("Password"), secretField(pass))),
    field(tr("One-time code secret (2FA)"), otp, tr("Long alphanumeric string from your password manager, not the 6-digit code.")),
    h("div", { class: "muted small" }, tr("🔒 Stored on this server and filled in automatically when the site asks for it."))];
  const config = cfgFields.length ? cfgFields : [h("div", { class: "muted" }, tr("This plugin has no settings."))];
  const els = section === "autofill" ? autofill : section === "config" ? config : [h("div", { class: "section-title" }, icon("key"), tr("Set up autofill")), autofill, cfgFields.length ? [h("div", { class: "section-title" }, icon("gear"), tr("Configuration")), cfgFields] : null];
  const collect = () => ({ credentials: { username: user.value, password: pass.value, otp_secret: otp.value }, config: Object.fromEntries(Object.entries(cfgInputs).map(([k, fn]) => [k, fn()])) });
  return [els, collect];
}
// Select options for loaded choices; keeps a saved value that is not among them.
function configChoices(value, found) {
  const list = found.map((o) => [o.value, o.label === o.value ? o.label : `${o.label} (${o.value})`]);
  const v = value === undefined || value === null ? "" : String(value);
  if (v && !found.some((o) => o.value === v)) list.unshift([v, tr`${v} (current, not found on the site)`]);
  if (!v) list.unshift(["", tr("Choose…")]);
  return list;
}
async function loadChoices(id) {
  try {
    S.ui.vncHidden = false;
    await api("POST", `/api/integrations/${id}/load-options`);
    toast(tr("Loading choices from the site…"));
    await reload("state", "run");
    render();
  } catch (e) { fail(e); }
}
// A running plugin asks to choose a config value; closing the dialog cancels.
const shownPrompts = new Set();
function choiceDialog(it, again) {
  const p = it.prompt;
  if (!p || (!again && shownPrompts.has(p.id))) return;
  // Another question's dialog is open: try again on a later poll.
  if ($(".modal-back[data-prompt]")) return;
  shownPrompts.add(p.id);
  const plugin = S.plugins.find((entry) => entry.id === S.integrations.find((i) => i.id === it.integration_id)?.plugin_id)?.definition;
  const answer = async (body) => { await api("POST", `/api/integrations/${it.integration_id}/choose`, { prompt: p.id, ...body }); await reload("state", "run", "integrations"); render(); };
  const pick = sel("", [["", tr("Choose…")], ...p.options.map((o) => [o.value, o.label === o.value ? o.label : `${o.label} (${o.value})`])]);
  const close = modal(tr`Choose ${pluginText(p.title, plugin)}`, [
    h("p", {}, tr`${it.name} found ${p.options.length} values for ${pluginText(p.title, plugin)}. Choose the one to use; it is saved in the integration's Configuration.`),
    field(pluginText(p.title, plugin), pick),
  ], [{ label: tr("Save"), class: "primary", onclick: async () => { if (!pick.value) throw new Error(tr("Choose a value")); await answer({ value: pick.value }); back.dataset.done = "1"; } }], false, tr("Cancel"));
  const back = [...document.querySelectorAll(".modal-back")].pop();
  back.dataset.prompt = p.id;
  // Cancel, a click outside or a closed dialog: tell the run nothing was chosen.
  new MutationObserver((_, obs) => { if (!back.isConnected) { obs.disconnect(); if (!back.dataset.done) answer({ cancel: true }).then(() => toast(tr("No value chosen"))).catch(() => {}); } }).observe(document.body, { childList: true });
  return close;
}
function integrationDialog(i) {
  const name = inp(i.name);
  const [els, collect, mailbox] = integrationForm(i, "all");
  const gate = mailbox && testGate(mailbox.connection, mailbox.test);
  const body = () => ({ kind: i.kind, plugin_id: i.plugin_id, name: name.value, in_run_all: i.in_run_all, ...collect() });
  modal(tr`Add ${i.name}`, [field(tr("Name"), name), els], [
    ...(gate ? [{ label: tr("Test connection"), keep: true, onclick: () => gate.test() }] : []),
    { label: tr("Save and run"), gate, onclick: async () => { const r = await api("POST", "/api/integrations", body()); await reload("integrations", "state"); location.hash = "#/integration/" + r.id; startRun("force", [r.id]); } },
    { label: tr("Save"), class: "primary", gate, onclick: async () => { const r = await api("POST", "/api/integrations", body()); toast(tr("Saved")); await reload("integrations", "state"); location.hash = "#/integration/" + r.id; render(); } },
  ], true);
}

function integrationPage(id) {
  const i = S.integrations.find((x) => x.id === id);
  if (!i) return h("div", { class: "content" }, h("div", { class: "card empty" }, tr("Plugin Instance Not Loaded")));
  const tab = S.ui.integTab === (i.kind === "test" ? "config" : "results") ? "autofill" : S.ui.integTab;
  const plugin = S.plugins.find((p) => p.id === i.plugin_id), changes = may("integrations:change");
  const runItemNow = S.run?.run?.items?.find((x) => x.integration_id === i.id);
  const runningThis = S.run?.running && runItemNow && ["queued", "checking", "sign_in", "options", "choosing", "collecting"].includes(runItemNow.status);
  const lr = i.last_run || {};
  const test = i.kind === "test";
  const tabs = test ? [["autofill", "gear", tr("Settings")], ["results", "doc", tr("Values read")], ["advanced", "gear", tr("Advanced")]] : i.kind === "email" ? [["autofill", "key", tr("Mailbox")], ["advanced", "doc", tr("Advanced")]] : [["autofill", "key", tr("Autofill")], ["config", "gear", tr("Configuration")], ["advanced", "doc", tr("Advanced")]];
  const [els, collect, mailbox] = integrationForm(i, tab === "config" ? "config" : "autofill");
  const save = async () => { await api("PATCH", `/api/integrations/${i.id}`, collect()); toast(tr("Saved")); await reload("integrations"); render(); };
  let tabBody;
  if (tab === "advanced") {
    const inRun = h("input", { type: "checkbox", role: "switch", checked: i.in_run_all, "aria-label": tr("Part of Run all"), onchange: async (e) => { await api("PATCH", `/api/integrations/${i.id}`, { in_run_all: e.target.checked }); toast(tr("Saved")); await reload("integrations"); } });
    tabBody = h("div", {},
      h("div", { class: "rows" },
        rowItem(tr("Part of Run all"), tr("Run all and automatic collecting start this integration when it is its turn."), inRun),
        i.kind === "plugin" ? rowItem(tr("Fresh browser for every run"), tr("Off (recommended): the browser keeps its cookies, so the site remembers the sign-in and collecting can run on its own at night. On: every run starts signed out; that needs the saved password (and one-time code secret) or you signing in each time."),
          h("input", { type: "checkbox", role: "switch", checked: !!i.fresh_session, "aria-label": tr("Fresh browser for every run"), onchange: async (e) => { await api("PATCH", `/api/integrations/${i.id}`, { fresh_session: e.target.checked }); toast(tr("Saved")); await reload("integrations"); } })) : null,
        rowItem(tr("Show invoices"), tr("Only this integration's invoices in the invoice list."), h("button", { "data-reads": true, class: "btn sm", onclick: () => goToInvoices({ integration: i.id, vendor: "" }) }, tr("Open ↗"))),
        i.kind === "plugin" ? rowItem(tr("Clear saved cookies"), tr("The browser forgets all cookies and the sign-in for this integration; the next run starts signed out."), h("button", { class: "btn sm", onclick: () => confirmBox(tr("Clear saved cookies"), tr("Forget this integration's cookies and sign-in? The next run starts signed out."), tr("Clear cookies"), async () => { await api("POST", `/api/integrations/${i.id}/forget-session`); toast(tr("Cookies cleared")); }) }, tr("Clear cookies"))) : null,
        i.kind === "email" ? rowItem(tr("Read emails again"), tr("The next run also reads emails that BillCraft has already seen. Use it to find invoices that were skipped."), h("button", { class: "btn sm", onclick: () => readMailsAgain(i) }, tr("Read again"))) : null,
        test ? rowItem(tr("Delete test invoices"), tr("All invoices that this integration made, and vendors that have no others."), h("button", { class: "btn sm danger", disabled: runningThis, onclick: () => confirmBox(tr("Delete test invoices"), tr("Delete all invoices of this integration for good? They do not go to Recently Deleted. Copies that were already exported or sent to the ERP stay there."), tr("Delete"), async () => { const { deleted } = await api("DELETE", `/api/integrations/${i.id}/test-invoices`); testComparisons.delete(i.id); toast(trn(deleted, "{0} test invoice deleted", "{0} test invoices deleted", deleted)); await reload("docs", "vendors", "state", "orgs"); render(); }) }, tr("Delete"))) : null,
        rowItem(tr("Remove integration"), test ? tr("Its invoices stay, but can no longer be exported. Delete them first if you do not need them.") : tr("Its invoices stay."), h("button", { class: "btn sm danger", onclick: () => confirmBox(tr("Remove integration"), tr`Remove ${i.name}? Its invoices stay.`, tr("Remove"), async () => { await api("DELETE", `/api/integrations/${i.id}`); await reload("integrations", "state"); location.hash = "#/invoices"; }) }, tr("Remove")))),
      plugin && can("admin") ? h("section", { class: "settings-section" }, h("div", { class: "section-title" }, icon("code"), tr("Plugin steps")), h("pre", { class: "log mono", style: "max-height:420px" }, JSON.stringify(plugin.definition, null, 2)), h("button", { class: "btn sm", onclick: () => editPlugin(plugin.definition, plugin) }, tr("Edit plugin"))) : null);
  } else if (tab === "results") {
    tabBody = testInvoiceResults(i);
  } else {
    tabBody = h("div", { class: "card", style: "background:var(--muted)" }, els);
  }
  const bar = !changes || ["advanced", "results"].includes(tab) ? null : saveBar(tabBody, { save, changed: tracked(collect), kept: keptTest(i.id, i.email), ...mailbox });
  if (bar?.testRow) tabBody.append(bar.testRow);
  // A run uses the saved settings.
  const whenSaved = (action) => () => bar?.changed() ? toast(tr("Save your changes first."), true) : action();
  const testDone = !runningThis && runItemNow && S.run?.run?.mode === "sign-in";
  const optionsDone = !runningThis && runItemNow && S.run?.run?.mode === "options";
  const missing = i.kind === "plugin" && missingPlugin("collector", i.plugin_id);
  const statusText = missing ? tr("Plugin not installed") : runningThis ? itemText(runItemNow) : optionsDone ? (runItemNow.status === "done" ? serverText(runItemNow.reason) || tr("Choices loaded") : tr`Loading choices: ${serverText(runItemNow.reason) || STATES[runItemNow.status] || runItemNow.status}`) : testDone ? (runItemNow.status === "done" ? serverText(runItemNow.reason) || tr("Sign-in works") : tr`Sign-in test: ${serverText(runItemNow.reason) || STATES[runItemNow.status] || runItemNow.status}`) : lr.status === "success" ? tr`Last run ${ago(lr.at)} · ${lr.new_documents} new` : lr.status === "failed" ? tr`Last run failed: ${serverText(lr.message)}` : lr.status === "needs_sign_in" ? tr("Needs sign-in") : lr.status === "needs_choice" ? serverText(lr.message) || tr("Needs a choice in Configuration") : lr.status ? tr`Last run ${ago(lr.at)}` : tr("Ready to run");
  const live = (S.run?.live || []).includes(i.id);
  return Object.assign(h("div", { class: "content", style: "max-width:900px" },
    missing ? h("div", { class: "row", style: "margin-bottom:12px" }, pluginMissing("collector", i.plugin_id, may("plugins:change") ? tr("The settings stay, but nothing is collected until you install it.") : tr("The settings stay, but nothing is collected until an administrator installs it."))) : null,
    h("div", { class: "card", style: "padding:0;overflow:hidden" },
      h("div", { class: "row", style: "padding:18px 20px 6px" }, integrationAvatar(i, "avatar"),
        h("b", !changes ? { style: "font-size:17px" } : { style: "font-size:17px;cursor:pointer", title: tr("Rename"), onclick: () => { const n = inp(i.name); modal(tr("Rename"), [field(tr("Name"), n)], [{ label: tr("Save"), class: "primary", onclick: async () => { await api("PATCH", `/api/integrations/${i.id}`, { name: n.value }); await reload("integrations"); render(); } }]); } }, i.name, " ", changes && icon("pencil")),
        plugin?.homepage ? h("a", { class: "muted small", href: plugin.homepage, target: "_blank" }, plugin.homepage.replace(/^https?:\/\//, "")) : null),
      h("div", { class: "tabs", style: "padding:0 16px;margin-bottom:0" }, tabs.map(([k, ic, l]) => h("button", { class: tab === k ? "active" : "", onclick: () => { S.ui.integTab = k; render(); } }, l))),
      h("div", { style: "padding:18px 20px" }, lockedUnless(changes, tabBody)),
      h("div", { class: "row", style: "padding:14px 20px;border-top:1px solid var(--border)" },
        h("span", { class: "dot " + (runningThis ? "green pulse" : lr.status === "failed" ? "red" : ["needs_sign_in", "needs_choice"].includes(lr.status) ? "amber" : "") }), h("span", {}, statusText), h("span", { class: "spacer" }),
        runningThis ? (can("admin") || S.run?.run?.org_id) && h("button", { class: "btn", onclick: async () => { await api("POST", "/api/run/stop"); toast(tr("Stopping…")); } }, tr("Stop Run"))
          : h("div", { class: "row" },
            test || !changes ? null : h("button", { class: "btn", disabled: S.state.running || !!missing, title: tr("Open the site and sign in, without collecting"), onclick: whenSaved(() => testSignIn(i.id)) }, icon("key"), tr("Test sign-in")),
            h("button", { class: "btn primary", disabled: S.state.running || !!missing, onclick: whenSaved(() => startRun("force", [i.id])) }, icon("play"), tr("Start"))))),
    runningThis && runItemNow.status === "choosing" && runItemNow.prompt && changes ? h("div", { class: "card row", style: "margin-top:12px" }, h("span", {}, itemText(runItemNow)), h("span", { class: "spacer" }), h("button", { class: "btn primary", onclick: () => choiceDialog(runItemNow, true) }, tr("Choose"))) : null,
    live ? liveView(i.id, runItemNow) : null,
    runItemNow && (runningThis || runItemNow.log?.length) ? h("div", {}, h("div", { class: "section-title" }, tr("Run log")), h("div", { class: "log mono", "data-log": i.id }, (runItemNow.log || []).map(serverText).join("\n") || tr("Nothing yet"))) : null), { headActions: bar });
}

// ---------- login & start ----------
// The page that stands in for the app until the sign-in is complete, or false.
let loginVisible = false;
/** The desktop app has a popup for the sign-in. This page stays below it, for someone who closes the popup. */
function askDesktopApp() { if (window.billcraftDesktopApp) location.href = "billcraft-app:sign-in"; }
function showLogin() {
  clearTimeout(pollTimer);
  if (loginVisible === "login") return;
  loginVisible = "login";
  const name = account.people ? h("input", { type: "text", placeholder: tr("Name"), "aria-label": tr("Name"), autocomplete: "username", style: "width:100%;margin:12px 0 0" }) : null;
  const pw = h("input", { type: "password", placeholder: tr("Password"), "aria-label": tr("Password"), autocomplete: "current-password", style: "width:100%;margin:12px 0" });
  // Someone else can sign in here than before.
  const signedIn = () => { S.state = null; start(); };
  // The window of the desktop app belongs to one person, so it stays signed in unless they say no.
  const stay = checkbox(tr("Stay signed in"), !!window.billcraftDesktopApp);
  const browser = () => ({ stay: stay.input.checked, desktop_app: !!window.billcraftDesktopApp });
  let code = null, sending = false;
  const go = async () => {
    if (sending || code && !code.value.trim()) return;
    sending = true;
    try {
      const r = await fetch(instancePath("/api/login"), { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ name: name?.value || "", password: pw.value, code: code?.value, ...browser() }) });
      if (r.ok) return signedIn();
      const reply = await r.json();
      if (!reply.needsCode || code) throw new Error(serverText(reply.error) || tr("Login Failed"));
      code = h("input", { type: "text", "aria-label": tr("Code"), placeholder: tr("Code"), autocomplete: "one-time-code", maxlength: 40, style: "width:100%;margin:12px 0" });
      code.addEventListener("keydown", enter);
      for (const part of [name, pw, passkey]) if (part) part.hidden = true;
      hint.textContent = tr("Enter the code from your authenticator app, or one of your recovery codes.");
      pw.after(code);
      code.focus();
    } catch (e) { fail(e); refreshLogin(); } finally { sending = false; }
  };
  const passkey = account.passkeys && passkeysWork() ? h("button", { class: "btn", style: "width:100%;justify-content:center;margin-top:8px", onclick: async () => {
    passkey.disabled = true;
    try { await signInWithPasskey(browser()); signedIn(); } catch (e) { fail(e); } finally { passkey.disabled = false; }
  } }, icon("key"), tr("Sign in with a passkey")) : null;
  const enter = (e) => { if (e.key === "Enter") go(); };
  name?.addEventListener("keydown", enter);
  pw.addEventListener("keydown", enter);
  const hint = h("div", { class: "muted small" }, !name ? tr("Enter the password of this server.") : account.serverPassword ? tr("Enter your name and password. To create a new administrator, leave the name empty and enter the password of this server.") : tr("Enter your name and password."));
  showInsteadOfPage(h("div", { class: "login" }, h("div", { class: "card" }, h("img", { src: iconUrl(), alt: "" }), h("h2", {}, tr("Welcome to BillCraft")), hint, name, pw, stay, h("button", { class: "btn primary", style: "width:100%;justify-content:center", onclick: go }, tr("Sign in")), passkey, languageChoice({ style: "margin-top:16px" }))));
  (name || pw).focus();
}

/** What the login page offers can have changed since this page was opened. */
async function refreshLogin() {
  const auth = await fetch(instancePath("/api/auth")).then((reply) => reply.json()).catch(() => null);
  const now = auth && { people: !!auth.people, passkeys: !!auth.passkeys, serverPassword: !!auth.serverPassword };
  if (!now || loginVisible !== "login" || Object.keys(now).every((key) => now[key] === !!account[key])) return;
  const field = (label) => $(`.login input[aria-label="${label}"]`);
  if (field(tr("Code"))) return;
  const typed = [tr("Name"), tr("Password")].map((label) => [label, field(label)?.value]);
  const stays = $(".login .check input")?.checked;
  account = { ...account, ...now };
  loginVisible = false;
  showLogin();
  for (const [label, value] of typed) if (value && field(label)) field(label).value = value;
  if (stays !== undefined && $(".login .check input")) $(".login .check input").checked = stays;
}

/** Someone entered the server password, which only creates an administrator. */
function showNewAdministrator() {
  clearTimeout(pollTimer);
  if (loginVisible === "administrator") return;
  loginVisible = "administrator";
  const input = (label, attrs) => h("input", { type: "password", placeholder: label, "aria-label": label, maxlength: 1000, autocomplete: "new-password", style: "width:100%;margin-top:8px", ...attrs });
  const name = input(tr("Your name"), { type: "text", maxlength: 100, autocomplete: "username" }), password = input(tr("New password")), again = input(tr("Repeat the password"));
  const go = async () => {
    if (button.disabled) return;
    button.disabled = true;
    try {
      if (!name.value.trim()) throw new Error(tr("Enter a name"));
      if (password.value !== again.value) throw new Error(tr("The passwords are different"));
      await api("POST", "/api/administrator", { name: name.value, password: password.value });
      await start();
    } catch (error) { fail(error); } finally { button.disabled = false; }
  };
  const button = h("button", { class: "btn primary", style: "width:100%;justify-content:center;margin:12px 0 8px", onclick: go }, tr("Continue"));
  for (const field of [name, password, again]) field.addEventListener("keydown", (event) => { if (event.key === "Enter") go(); });
  showInsteadOfPage(h("div", { class: "login" }, h("div", { class: "card" }, h("img", { src: iconUrl(), alt: "" }), h("h2", {}, tr("Create your sign-in")),
    h("p", { class: "muted small" }, account.people ? tr("The password of this server only adds an administrator. If you already have your own sign-in, sign out and enter your name.")
      : tr("The password of this server is only for the setup. From now on, you sign in as an administrator with your own name and a second step.")),
    name, password, again, h("p", { class: "muted small" }, tr("The password needs at least 10 characters.")), button,
    h("button", { class: "btn ghost", onclick: signOut }, tr("Sign out")))));
  name.focus();
}

/** An administrator signed in, but has to set up a passkey or codes before anything else. */
function showSecondStep() {
  clearTimeout(pollTimer);
  if (loginVisible === "setup") return;
  loginVisible = "setup";
  const saved = async () => { S.state = null; await start(); };
  const wide = "width:100%;justify-content:center;margin-top:8px", works = passkeysWork();
  showInsteadOfPage(h("div", { class: "login" }, h("div", { class: "card" }, h("img", { src: iconUrl(), alt: "" }), h("h2", {}, tr("Set up a second step")),
    h("p", { class: "muted small" }, tr("Administrators can change everything, so a password alone is not enough for them. Choose one now. You can add the other one later under your account.")),
    h("button", { class: `btn${works ? " primary" : ""}`, style: wide, disabled: !works, onclick: () => passkeyDialog(saved) }, icon("key"), tr("Add a passkey")),
    h("button", { class: `btn${works ? "" : " primary"}`, style: wide, onclick: () => codesDialog(saved).catch(fail) }, tr("Use codes from an app")),
    h("p", { class: "muted small" }, works ? tr("A passkey uses your fingerprint, face or PIN on this address.") : tr("Passkeys need an address with HTTPS and a browser with passkeys.")),
    h("button", { class: "btn ghost", onclick: signOut }, tr("Sign out")))));
}

/** Someone signed in, but sees no organization yet. */
function showNoOrganization(message) {
  showInsteadOfPage(h("div", { class: "login" }, h("div", { class: "card" }, h("img", { src: iconUrl(), alt: "" }), h("h2", {}, tr("No access yet")), h("p", { class: "muted small" }, message),
    h("button", { class: "btn", onclick: () => start() }, tr("Try again")), " ", h("button", { class: "btn", onclick: signOut }, tr("Sign out")))));
}
async function signOut() { await fetch(instancePath("/api/logout"), { method: "POST" }); location.reload(); }

let pollTimer = null;
const waitsForMailCheck = (d) => !d.deleted_at && d.status === "pending" && d.email?.check?.verdict === "waiting";
let mailChecksChanged = false;
/** The check of an email attachment ends some seconds after the run. An open review stays as it is. */
async function refreshMailChecks() {
  const waiting = S.docs.filter(waitsForMailCheck).length;
  if (waiting) await reload("docs");
  mailChecksChanged ||= S.docs.filter(waitsForMailCheck).length !== waiting;
  // Draw on a later poll if a person is using the page now.
  if (!mailChecksChanged || inboxView.reviewing || document.activeElement?.tagName === "SELECT" || $(".modal-back") || $(".menu")) return;
  mailChecksChanged = false;
  render();
}
async function poll() {
  clearTimeout(pollTimer);
  if (loginVisible) return;
  try {
    const wasRunning = S.state?.running;
    const before = S.run;
    await reload("state", "run");
    const [a, section] = parts();
    // A whole run can pass between two looks, for example while the computer sleeps.
    const missed = !wasRunning && !S.state.running && before && before.run?.id !== S.run?.run?.id;
    let changed = missed || wasRunning !== S.state.running;
    if (missed || wasRunning && !S.state.running) { await reload("docs", "integrations", "vendors", "orgs", "tags"); if (wasRunning) toast(tr("Collecting finished")); }
    else if (S.state.running) await reload("docs", "integrations");
    else if (a === "inbox") await refreshMailChecks();
    else if ((!a || a === "invoices") && !S.ui.selected && invoiceResults?.accepted !== S.state.counts?.invoices) {
      // Auto Accept takes an invoice from an email some seconds after the run.
      await reload("docs");
      changed = true;
    } else if ((!a || a === "invoices") && !S.ui.selected && invoiceResults?.data?.pdf_search?.waiting) await refreshSearch();
    if ($(".side-destinations")) await refreshDestinations();
    showNewerRelease();
    if (loginVisible) return;
    const prompts = (S.run?.run?.items || []).filter((it) => it.status === "choosing" && it.prompt && may("integrations:change"));
    // A question that is over (answered elsewhere, run stopped) closes its dialog.
    document.querySelectorAll(".modal-back[data-prompt]").forEach((b) => { if (!prompts.some((it) => it.prompt.id === b.dataset.prompt)) { b.dataset.done = "1"; b.remove(); } });
    prompts.forEach((it) => choiceDialog(it));
    const typing = document.activeElement && ["INPUT", "TEXTAREA", "SELECT", "IFRAME"].includes(document.activeElement.tagName);
    const sig = JSON.stringify([S.state.running, (S.run?.run?.items || []).map((i) => i.status), S.run?.live || []]);
    const vncOpen = !!$(".vnc-frame") && sig === window.__lastSig;
    // Drawing the page again would drop a running test. A finished one stays.
    const testing = !!$(".test-row.testing");
    window.__lastSig = sig;
    // The Collect page stays as it is until there is something new to show.
    const collectNews = a === "collect" && (earlierRuns.failed || collectFacts() !== collectShown);
    const busy = testing || !!$(".modal-back") || !!$(".invoice-window") || !!$(".menu") || vncOpen || !!$(".save-bar.unsaved");
    if (!typing && !busy && !(a === "settings" && section === "backup") && (collectNews || a === "integration" || changed)) {
      if (earlierRuns.failed) earlierRuns = { key: "", org: "", list: null };
      renderInPlace();
    }
  } catch (e) { /* offline or signed out */ }
  if (!loginVisible) pollTimer = setTimeout(poll, S.state?.running ? 2500 : 6000);
}

async function start() {
  try {
    const auth = await fetch(instancePath("/api/auth")).then((r) => r.json());
    account = { ...account, people: !!auth.people, passkeys: !!auth.passkeys, serverPassword: !!auth.serverPassword, role: auth.role || "admin" };
    if (auth.required && !auth.signedIn) { askDesktopApp(); return showLogin(); }
    if (auth.needsAdministrator) return showNewAdministrator();
    if (auth.needsSecondStep) return showSecondStep();
    await reload();
    if (await keepLanguage()) return;
    loginVisible = false;
    if (!await openFromErp()) {
      applyHash();
      render();
    }
    poll();
  } catch (e) {
    if (e.data?.needsAdministrator || e.data?.needsSecondStep) return;
    if (e.status === 403) { loginVisible = false; showNoOrganization(e.message); }
    else if (e.status !== 401) showInsteadOfPage(h("div", { class: "boot" }, tr`Could not load: ${e.message}`));
  }
}
start();
