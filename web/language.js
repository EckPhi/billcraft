"use strict";
// The language of the web interface. Texts stay in English in the code and are the keys of the
// translations in `languages/`, so a text without a translation appears in English.
// docs/translations.md explains how to add a text or a language.

const TRANSLATIONS = {};
// What people can choose. German joins when the whole interface is translated; until then,
// localStorage.setItem("billcraft-language", "de") turns it on in one browser.
const LANGUAGES = { en: "English" };

const language = (() => {
  const saved = localStorage.getItem("billcraft-language");
  if (/^[a-z]{2}$/.test(saved || "")) return saved;
  const wanted = (navigator.languages || []).map((tag) => tag.slice(0, 2).toLowerCase());
  return wanted.find((code) => LANGUAGES[code]) || "en";
})();
// Dates, numbers and amounts: the chosen language, in the form used in the person's region.
const locale = (() => {
  if (language === "en" && Object.keys(LANGUAGES).length === 1) return undefined;
  const tags = navigator.languages || [];
  const own = tags.find((tag) => tag.slice(0, 2).toLowerCase() === language);
  const region = tags[0]?.match(/-([A-Z]{2})$/)?.[1];
  return own || (region ? `${language}-${region}` : language);
})();
document.documentElement.lang = language;

const translation = (key) => TRANSLATIONS[language]?.[key];
// The key of a template: `Checked ${time}` becomes "Checked {0}".
const textKey = (strings) => strings.reduce((key, part, i) => `${key}{${i - 1}}${part}`);
const fillText = (text, values) => text.replace(/\{(\d+)\}/g, (_, i) => values[i] ?? "");

/** The text in the chosen language: tr("Save") or tr`Checked ${time}`. */
function tr(text, ...values) {
  const key = Array.isArray(text) ? textKey(text) : text;
  return values.length ? fillText(translation(key) ?? key, values) : translation(key) ?? key;
}
/** A text that depends on a number: trn(n, "{0} invoice added", "{0} invoices added", n). */
function trn(count, one, other, ...values) {
  const forms = translation(other);
  const form = forms ? forms[new Intl.PluralRules(language).select(Number(count))] ?? forms.other : Number(count) === 1 ? one : other;
  return fillText(form, values);
}
/** A sentence with elements in it, such as links, as children for h(): trParts`See ${link}.` */
function trParts(strings, ...values) {
  const key = textKey(strings);
  return (translation(key) ?? key).split(/\{(\d+)\}/).map((part, i) => i % 2 ? values[part] : part);
}
/** A label inside of a sentence. English writes it small, and German keeps its nouns large. */
const midSentence = (label) => language === "en" ? label.toLowerCase() : label;
/** Names as a list in a sentence: "a and b". */
const listText = (names) => new Intl.ListFormat(language).format(names);
