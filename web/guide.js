"use strict";
// The welcome guide, and the guide to new features. A guide only shows things: it opens the pages
// itself, never asks for a click on them and can be left at every step.
//
// A new feature gets a stop in `newStops`, with the version that brings it. `path` is its page and
// `mark` finds what the arrow points at. Without it, the guide still shows the page and the text.
// `when` leaves a stop out for people who cannot open its page.

/** The first of these elements that is visible. */
const firstShown = (...selectors) => selectors.map((selector) => $(selector)).find((element) => element?.getClientRects().length);

const welcomeStops = () => [
  { when: may("integrations:change"), path: "#/invoices", mark: () => firstShown(".side-integrations"), title: tr("Where invoices come from"),
    text: tr("An integration collects invoices from a website or an email account. The plus adds one.") },
  { path: "#/collect", mark: () => firstShown(".cards .card", ".page-head"), title: tr("Collect new invoices"),
    text: tr("Here you see what was collected, and start it by hand. It goes on in the background while you do something else.") },
  { path: "#/inbox", mark: () => firstShown(".inbox-list .vendor-block", ".inbox-body .card"), title: tr("Review what arrives"),
    text: tr("Invoices from emails and scans wait here. Check the values next to the PDF, then accept or ignore them.") },
  { path: "#/invoices", mark: () => firstShown(".invoice-search")?.parentElement, title: tr("Find any invoice"),
    text: tr("Accepted invoices are listed here. The search also looks inside the PDFs.") },
  { path: "#/attention", mark: () => firstShown(".page-body > .card", ".page-body > .rows", ".page-head"), title: tr("See what needs you"),
    text: tr("Unpaid or missing invoices and failed exports show up here, so you don’t have to look for them.") },
  { path: "#/vendors", mark: () => firstShown(".page-body table tr:nth-child(2)", ".page-head"), title: tr("Know your vendors"),
    text: tr("Here are the bank details and rules of each vendor. BillCraft warns you when an invoice shows another IBAN.") },
  { when: opens("export"), path: "#/settings/export", mark: () => firstShown(".page .content .rows", ".page-head"), title: tr("Send invoices on"),
    text: tr("Invoices can go to a folder, an accounting service or your ERP, also automatically.") },
  { when: may("plugins:change"), path: "#/settings/plugins", mark: () => firstShown(".plugin-toolbar", ".page-head"), title: tr("Add more with plugins"),
    text: tr("Plugins connect more websites, accounting services and ERPs. Their updates appear here too.") },
  { path: "#/invoices", mark: () => firstShown(".guide-button"), title: tr("That’s it"),
    text: tr("You can open this guide again here at any time.") },
];

const newStops = () => [
  { version: "2.17.0", path: "#/invoices", mark: () => firstShown(".guide-button"), title: tr("A guide to BillCraft"),
    text: tr("The welcome guide shows the most important pages. You can open it here at any time.") },
  { version: "2.17.0", path: S.state.person ? "#/account" : "#/settings/general", mark: () => firstShown(".language-choice")?.closest(".rowi"), title: tr("BillCraft speaks German"),
    text: tr("You choose your language here. With your own sign-in, it applies on all your devices.") },
  { version: "2.17.0", when: !!S.state.person, path: "#/account", mark: () => firstShown(".own-keys"), title: tr("Keys for programs and AI assistants"),
    text: tr("With your own key, a program works in your name. You choose what it may do.") },
  { version: "2.17.0", when: can("admin") && S.state.passwordProtected, path: "#/settings/people", mark: () => firstShown(".page .rows"), title: tr("More rights for editors"),
    text: tr("An editor can get rights to single settings, such as tags or integrations, without becoming an administrator.") },
  { version: "2.18.0", path: "#/attention", mark: () => firstShown(".page-head"), title: tr("Reminders from your vendors"),
    text: tr("BillCraft recognizes payment reminders in emails and lists them here with their invoice. Settings → Notifications can send you a message about them.") },
  { version: "2.18.0", when: !!S.state.person, path: "#/account", mark: () => firstShown(".sign-in-places"), title: tr("Stay signed in"),
    text: tr("You can now stay signed in after you close BillCraft. Here you see all your devices, and sign out one that you no longer use.") },
  { version: "2.18.0", when: can("editor"), path: "#/vendors", mark: () => firstShown(".page-body table tr:nth-child(2)", ".page-head"), title: tr("How a vendor is usually paid"),
    text: tr("Edit a vendor to choose it, for example direct debit. New invoices then start with it if they say nothing clear.") },
  { version: "2.18.0", when: can("admin") && S.state.passwordProtected, path: "#/settings/people", mark: () => firstShown(".page .rows"), title: tr("Editors can manage plugins"),
    text: tr("You can let an editor install and update plugins. Letting plugins send data is a level of its own.") },
  { version: "2.18.0", when: can("editor"), path: "#/inbox", mark: () => firstShown(".inbox-list .vendor-block", ".inbox-body .card"), title: tr("Missing fields are marked"),
    text: tr("An open invoice shows which required fields are empty. You can accept it once they are set, including how it is paid.") },
  { version: "2.18.0", when: can("editor"), path: "#/payments", mark: () => firstShown(".pay-table", ".page-head"), title: tr("Pay several invoices at once"),
    text: tr("Choose invoices, download one file and upload it to your bank. The list also shows until when a cash discount counts.") },
  { version: "2.18.0", when: can("editor"), path: "#/inbox", mark: () => firstShown(".auto-accept-offer", ".page-head"), title: tr("Less to click for known vendors"),
    text: tr("After three invoices of a vendor without a correction, BillCraft offers here to accept the next ones by itself. Anything unusual still waits for you, and says why.") },
  { version: "2.18.0", when: can("editor"), path: "#/inbox", mark: () => firstShown(".inbox-list .vendor-block", ".inbox-body .card"), title: tr("BillCraft learns where values are"),
    text: tr("Correct a value once, and BillCraft looks in the same place on the next invoice of this vendor. The vendor shows what it remembers.") },
];

/** The numbers of a version, without the name of a test build, such as [2, 17, 0]. */
const versionNumbers = (version) => (version || "").match(/^(\d+)\.(\d+)\.(\d+)/)?.slice(1).map(Number) || [0, 0, 0];
const newerVersion = (a, b) => {
  const [left, right] = [versionNumbers(a), versionNumbers(b)];
  const at = left.findIndex((number, i) => number !== right[i]);
  return at >= 0 && left[at] > right[at];
};
const forThisPerson = (stops) => stops.filter((stop) => stop.when ?? true);
/** The stops about the features that came after a version. */
const stopsSince = (seen) => forThisPerson(newStops()).filter((stop) => newerVersion(stop.version, seen) && !newerVersion(stop.version, S.state.version));

// The version up to which the person has seen or refused a guide. Without a sign-in, the browser remembers it.
const guideSeen = () => {
  const { person } = S.state;
  if (!person) return localStorage.getItem("billcraft-guide") || "";
  return guideAnswer && guideAnswer.person === person.id ? guideAnswer.version : person.guide;
};
// An older answer of the server, which is still on its way, must not bring the offer back.
let guideAnswer = null;
async function keepGuideSeen() {
  const version = versionNumbers(S.state.version).join(".");
  if (!S.state.person) return localStorage.setItem("billcraft-guide", version);
  guideAnswer = { person: S.state.person.id, version };
  await api("PUT", "/api/account/guide", { version });
}

/** A card in the sidebar. It covers nothing, and either answer removes it for good. */
function guideOffer() {
  if (!S.state) return null;
  const seen = guideSeen();
  const stops = seen ? stopsSince(seen) : forThisPerson(welcomeStops());
  if (!stops.length) return null;
  const title = seen ? tr("New in BillCraft") : tr("A quick look around?");
  const answer = (show) => {
    $(".guide-offer")?.remove();
    keepGuideSeen().catch(fail);
    if (show) startGuide(stops);
  };
  return h("section", { class: "guide-offer", "aria-label": title }, h("b", {}, title),
    h("p", {}, seen ? stops.map((stop) => stop.title).join(" · ") : tr("See the most important pages in about a minute.")),
    h("div", { class: "row" }, h("button", { class: "btn sm primary", onclick: () => answer(true) }, tr("Show me")), h("button", { class: "btn sm ghost", onclick: () => answer(false) }, tr("No thanks"))));
}
function guideButton() {
  return h("button", { class: "icon-btn guide-button", title: tr("Guide"), "aria-label": tr("Guide"), onclick: (event) => {
    const item = (label, stops) => stops.length ? h("button", { class: "mi", onclick: () => { close(); startGuide(stops); } }, label) : null;
    // What is new stays here until the next version with new stops.
    const known = stopsSince("");
    const latest = known.reduce((newest, stop) => newerVersion(stop.version, newest) ? stop.version : newest, "");
    const close = popup(event.currentTarget, [item(tr("Welcome guide"), forThisPerson(welcomeStops())), item(tr("What’s new"), known.filter((stop) => stop.version === latest))]);
  } }, "?");
}

let guide = null;
const GUIDE_GAP = 44, GUIDE_EDGE = 3, GUIDE_PAD = 6;

function startGuide(stops) {
  guide?.end();
  const cameFrom = location.hash, focused = document.activeElement?.closest("button:not(.menu *)");
  let at = 0, shown = "", frame = 0, settled = 0;
  const marks = h("div", { class: "guide-marks", "aria-hidden": "true" });
  const title = h("h2", { id: "guide-title" }), text = h("p", { id: "guide-text" }), count = h("span", { class: "guide-count" });
  const end = (goBack = true) => {
    cancelAnimationFrame(frame);
    removeEventListener("keydown", keys, true);
    guide = null;
    document.documentElement.classList.remove("guide-open");
    if (!goBack) return layer.remove();
    if (location.hash !== cameFrom) location.hash = cameFrom || "#/invoices";
    // A second click on "Done" must not reach the page below.
    layer.classList.add("guide-over");
    setTimeout(() => {
      layer.remove();
      // The page has changed meanwhile, which dropped the focus.
      if (document.activeElement === document.body) (focused?.isConnected ? focused : $(".guide-button"))?.focus({ preventScroll: true });
    }, 400);
  };
  const go = (to) => {
    if (to >= stops.length) return end();
    if (to < 0) return;
    at = to;
    shown = "";
    settled = performance.now() + 1500;
    title.textContent = stops[at].title;
    text.textContent = stops[at].text;
    count.textContent = tr`${at + 1} of ${stops.length}`;
    back.hidden = !at;
    next.textContent = at === stops.length - 1 ? tr("Done") : tr("Next");
    if (location.hash !== stops[at].path) location.hash = stops[at].path;
    next.focus({ preventScroll: true });
  };
  const back = h("button", { class: "btn sm ghost", onclick: () => go(at - 1) }, tr("Back"));
  const next = h("button", { class: "btn sm primary guide-next", onclick: () => go(at + 1) });
  const close = h("button", { class: "icon-btn guide-close", title: tr("End the guide"), "aria-label": tr("End the guide"), onclick: () => end() }, "×");
  // It stays in one place, with its buttons at the bottom, so that Next is always under the mouse.
  const card = h("div", { class: "guide-card" }, close, h("div", { "aria-live": "polite" }, title, text),
    h("div", { class: "row" }, count, h("span", { class: "spacer" }), back, next));
  const layer = h("div", { class: "guide", role: "dialog", "aria-modal": "true", "aria-labelledby": "guide-title", "aria-describedby": "guide-text" }, marks, card);
  const keys = (event) => {
    if (layer.hidden || event.altKey || event.ctrlKey || event.metaKey) return;
    if (event.key === "Escape") end();
    else if (event.key === "ArrowRight") go(at + 1);
    else if (event.key === "ArrowLeft") go(at - 1);
    else if (event.key === "Tab") {
      const buttons = [close, back, next].filter((button) => !button.hidden);
      const from = buttons.indexOf(document.activeElement);
      buttons[(from + (event.shiftKey ? -1 : 1) + buttons.length) % buttons.length].focus();
    } else return;
    event.preventDefault();
    event.stopPropagation();
  };
  // The page below loads and changes by itself, so the marks follow it.
  const follow = () => {
    frame = requestAnimationFrame(follow);
    // Another person can sign in next.
    if (loginVisible || $(".login")) return end(false);
    // A question from a collection that runs comes first.
    const wasHidden = layer.hidden;
    layer.hidden = !!$(".modal-back");
    if (layer.hidden) return;
    if (wasHidden) next.focus({ preventScroll: true });
    const stop = stops[at], narrow = innerWidth <= 800, place = card.getBoundingClientRect();
    // The page appears only after its data has loaded.
    const mark = location.hash === stop.path && shownHash === stop.path ? stop.mark() : null;
    // Also again when something above it loads a little later. After that, the page stays where it is.
    if (mark && performance.now() < settled) {
      const { top, bottom } = mark.getBoundingClientRect();
      // In the middle, a small element is above the card.
      if (top < 0 || bottom > place.top - GUIDE_GAP) mark.scrollIntoView({ block: bottom - top > innerHeight / 2 ? "start" : "center" });
    }
    const target = markedBox(mark, place);
    // On a phone, the menu is far above the page.
    const menu = narrow || mark?.closest(".side") ? null : markedBox($(`.side-nav a[href="${stop.path}"]`), place);
    const now = JSON.stringify([target, menu, place, innerWidth, innerHeight]);
    if (now === shown) return;
    shown = now;
    marks.innerHTML = guideMarks(target, menu, place);
  };
  document.documentElement.classList.add("guide-open");
  document.body.append(layer);
  addEventListener("keydown", keys, true);
  guide = { end };
  go(0);
  follow();
}

/** The visible part of an element, with some space around it. A tall one ends above the card. */
function markedBox(element, card) {
  const r = element?.getBoundingClientRect();
  if (!r?.width || !r.height) return null;
  const left = Math.max(GUIDE_EDGE, r.left - GUIDE_PAD), right = Math.min(innerWidth - GUIDE_EDGE, r.right + GUIDE_PAD);
  const top = Math.max(GUIDE_EDGE, r.top - GUIDE_PAD);
  let bottom = Math.min(innerHeight - GUIDE_EDGE, r.bottom + GUIDE_PAD);
  const above = card.top - GUIDE_GAP;
  if (left < card.right && right > card.left && bottom > above && above - top >= GUIDE_GAP) bottom = above;
  return right > left && bottom > top ? { x: left, y: top, w: right - left, h: bottom - top } : null;
}

/** The arrow from the card to the target, as a path that is never straight. None if they are too close. */
function guideArrow(box, card) {
  const near = (value, from, size, edge = 24) => { const inset = Math.min(edge, size / 2); return Math.max(from + inset, Math.min(value, from + size - inset)); };
  // Where it leaves the card and where it ends. They are apart sideways, which gives the curve.
  const ends = (middle, from, size, cardFrom, cardSize, distance) => {
    const bend = Math.max(36, Math.min(110, distance / 2));
    let end = near(middle, from, size);
    if (Math.abs(end - middle) < bend) end = [near(middle - bend, from, size), near(middle + bend, from, size)].sort((a, b) => Math.abs(b - middle) - Math.abs(a - middle))[0];
    const missing = bend - Math.abs(end - middle);
    return [missing > 0 ? near(middle + (end > middle ? -missing : missing), cardFrom, cardSize) : middle, end];
  };
  const cx = card.left + card.width / 2, cy = card.top + card.height / 2, tip = 7, room = 30;
  const across = (from, to) => {
    const [y1, y2] = ends(cy, box.y, box.h, card.top, card.height, Math.abs(to - from));
    return `M${from} ${y1}C${(from + to) / 2} ${y1} ${(from + to) / 2} ${y2} ${to} ${y2}`;
  };
  const upright = (from, to) => {
    const [x1, x2] = ends(cx, box.x, box.w, card.left, card.width, Math.abs(to - from));
    return `M${x1} ${from}C${x1} ${(from + to) / 2} ${x2} ${(from + to) / 2} ${x2} ${to}`;
  };
  if (box.x + box.w + room <= card.left) return across(card.left, box.x + box.w + tip);
  if (box.x - room >= card.right) return across(card.right, box.x - tip);
  if (box.y + box.h + room <= card.top) return upright(card.top, box.y + box.h + tip);
  if (box.y - room >= card.bottom) return upright(card.bottom, box.y - tip);
  return "";
}

function guideMarks(target, menu, card) {
  const rect = (box, extra) => box ? `<rect x="${box.x}" y="${box.y}" width="${box.w}" height="${box.h}" rx="9" ${extra}/>` : "";
  const arrow = target || menu ? guideArrow(target || menu, card) : "";
  return `<svg width="100%" height="100%"><defs>
    <mask id="guide-holes"><rect width="100%" height="100%" fill="#fff"/>${rect(target, 'fill="#000"')}${rect(menu, 'fill="#000"')}</mask>
    <marker id="guide-tip" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="5" markerHeight="5" orient="auto"><path d="M1 1 9 5 1 9"/></marker></defs>
    <rect class="guide-shade" width="100%" height="100%" mask="url(#guide-holes)"/>
    ${rect(menu, 'class="guide-menu"')}${rect(target, 'class="guide-box"')}${arrow && `<path class="guide-arrow" d="${arrow}" marker-end="url(#guide-tip)"/>`}</svg>`;
}
