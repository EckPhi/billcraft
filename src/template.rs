//! `{{variable}}` templates (plugin steps, export patterns, email subjects) and the parsers for
//! amounts and dates found on web pages.
use chrono::{Datelike, NaiveDate, NaiveDateTime, TimeZone, Utc};
use regex::Regex;
use serde_json::Value;
use std::sync::{LazyLock, OnceLock};

fn var_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\{\{\{?\s*&?\s*([\w.\-\[\]]+)\s*\}?\}\}").unwrap())
}

/// Look up `a.b.c` (or `a[0].b`) in a JSON context.
pub fn lookup<'a>(ctx: &'a Value, path: &str) -> Option<&'a Value> {
    let mut cur = ctx;
    for part in path
        .replace('[', ".")
        .replace(']', "")
        .split('.')
        .filter(|p| !p.is_empty())
    {
        cur = match cur {
            Value::Object(m) => m.get(part)?,
            Value::Array(a) => a.get(part.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(cur)
}

pub fn value_to_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        other => other.to_string(),
    }
}

/// Fill `{{...}}` with values from the context. Unknown variables become empty.
pub fn render(template: &str, ctx: &Value) -> String {
    var_re()
        .replace_all(template, |c: &regex::Captures| {
            lookup(ctx, &c[1]).map(value_to_text).unwrap_or_default()
        })
        .into_owned()
}

/// Like `render`, but a string that is exactly one `{{variable}}` gives the variable's own
/// value (an object stays an object), as plugins use for `"document": "{{invoice}}"`.
pub fn render_value(v: &Value, ctx: &Value) -> Value {
    match v {
        Value::String(s) => {
            let t = s.trim();
            if let Some(c) = var_re().captures(t) {
                if c.get(0).map(|m| m.as_str().len()) == Some(t.len()) {
                    return lookup(ctx, &c[1]).cloned().unwrap_or(Value::Null);
                }
            }
            Value::String(render(s, ctx))
        }
        Value::Array(a) => Value::Array(a.iter().map(|x| render_value(x, ctx)).collect()),
        Value::Object(m) => Value::Object(
            m.iter()
                .map(|(k, x)| (k.clone(), render_value(x, ctx)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Make a value safe for a file or folder name.
pub fn safe_name(s: &str) -> String {
    let out: String = s
        .chars()
        .map(|c| match c {
            '/' | '\\' => '_',
            c if (c as u32) < 0x20 || (0x80..=0x9f).contains(&(c as u32)) => '_',
            '?' | '%' | '*' | ':' | '|' | '"' | '<' | '>' => '_',
            c => c,
        })
        .collect();
    let out = out.trim().to_string();
    if !out.is_empty() && out.chars().all(|c| c == '.') {
        "_".repeat(out.len())
    } else {
        out
    }
}

/// Variables for export patterns and email subjects: vendor, invoiceId, documentId, year,
/// month, day, quarter, amount, currency.
pub fn export_vars(doc: &crate::model::Document) -> Value {
    let date = NaiveDate::parse_from_str(&doc.date, "%Y-%m-%d")
        .unwrap_or_else(|_| Utc::now().date_naive());
    let mut invoice_id = doc.label();
    if doc.invoice_id.is_empty() {
        invoice_id = without_pdf(invoice_id);
    }
    serde_json::json!({
        "vendor": if doc.vendor.is_empty() { "Unknown Vendor".to_string() } else { doc.vendor.clone() },
        "invoiceId": invoice_id,
        "documentId": doc.id,
        "year": date.year(),
        "month": format!("{:02}", date.month()),
        "day": format!("{:02}", date.day()),
        "quarter": format!("Q{}", (date.month0() / 3) + 1),
        "currency": doc.currency.clone().unwrap_or_else(|| "USD".into()),
        "amount": js_number(doc.amount.unwrap_or(0.0)),
        "type": doc.doc_type,
    })
}

/// A file name without its extension, unless that is all it has.
fn without_pdf(name: &str) -> &str {
    let stem = name
        .len()
        .checked_sub(4)
        .and_then(|end| name.split_at_checked(end))
        .filter(|(stem, end)| !stem.is_empty() && end.eq_ignore_ascii_case(".pdf"));
    stem.map_or(name, |(stem, _)| stem)
}

/// Numbers print like JavaScript does: 20 rather than 20.0.
fn js_number(v: f64) -> Value {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        serde_json::json!(v as i64)
    } else {
        serde_json::json!(v)
    }
}

/// Windows sends what is written to `NUL` or `COM1.pdf` to a device, whatever the folder.
fn is_device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    let stem = stem.to_ascii_uppercase();
    let numbered = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"));
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || numbered.is_some_and(|n| matches!(n.as_bytes(), [b'1'..=b'9']))
}

/// The text of a pattern can have characters that a Windows file name cannot. `D:` would even lead
/// to another drive.
fn for_windows(name: &str) -> String {
    let name = name.replace(['<', '>', ':', '"', '|', '?', '*'], "_");
    if is_device(&name) {
        format!("_{name}")
    } else {
        name
    }
}

fn clean_segments(path: &str) -> String {
    static SEP: OnceLock<Regex> = OnceLock::new();
    let sep = SEP.get_or_init(|| Regex::new(r"([ ._-]){2,}").unwrap());
    path.split(['/', '\\'])
        .map(|seg| {
            let seg = sep.replace_all(seg.trim(), "$1");
            seg.trim_matches(|c| c == ' ' || c == '-' || c == '_' || c == '.')
                .to_string()
        })
        .filter(|s| !s.is_empty())
        .map(|seg| {
            if cfg!(windows) {
                for_windows(&seg)
            } else {
                seg
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn render_pattern(pattern: &str, vars: &Value) -> String {
    let rendered = var_re()
        .replace_all(pattern, |c: &regex::Captures| {
            lookup(vars, &c[1])
                .map(|v| safe_name(&value_to_text(v)))
                .unwrap_or_default()
        })
        .into_owned();
    clean_segments(&rendered)
}

/// Variables that only the export by bank booking month knows.
const BOOKING_VARS: [&str; 6] = [
    "bookingDate",
    "bookingPeriod",
    "bookingYear",
    "bookingMonth",
    "bookingDay",
    "paidAmount",
];

/// An export by invoice date has no booking, so these variables would silently stay empty there.
pub fn reject_booking_vars(pattern: &crate::model::ExportPattern) -> anyhow::Result<()> {
    for part in [&pattern.sub_path_pattern, &pattern.file_pattern] {
        for found in var_re().captures_iter(part) {
            anyhow::ensure!(
                !BOOKING_VARS.contains(&&found[1]),
                "{} is only available in an export by bank booking month",
                &found[1]
            );
        }
    }
    Ok(())
}

/// Group references must resolve in this invoice's organization; names may change freely.
pub fn validate_groups(
    pattern: &crate::model::ExportPattern,
    c: &crate::classification::Classification,
) -> anyhow::Result<()> {
    validate_group_ids(
        pattern,
        &c.groups.iter().map(|g| g.id.as_str()).collect::<Vec<_>>(),
    )
}

/// The tag group IDs a pattern refers to with `{{groups.<id>}}`.
pub fn pattern_group_ids(pattern: &crate::model::ExportPattern) -> Vec<String> {
    [&pattern.sub_path_pattern, &pattern.file_pattern]
        .into_iter()
        .flat_map(|p| var_re().captures_iter(p))
        .filter_map(|c| c[1].strip_prefix("groups.").map(String::from))
        .collect()
}

pub fn validate_group_ids(
    pattern: &crate::model::ExportPattern,
    group_ids: &[&str],
) -> anyhow::Result<()> {
    for id in pattern_group_ids(pattern) {
        anyhow::ensure!(
            group_ids.contains(&id.as_str()),
            "Unknown export tag group: {id}"
        );
    }
    Ok(())
}

/// The relative path (with `.pdf`) a document is exported to.
pub fn export_path(
    doc: &crate::model::Document,
    pattern: &crate::model::ExportPattern,
    classification: &crate::classification::Classification,
) -> anyhow::Result<String> {
    let path = render_path(doc, export_vars(doc), pattern, classification)?;
    Ok(shorten_parts(&path, 251))
}

/// Limits every part of a path to `limit` bytes, not counting the final `.pdf`.
fn shorten_parts(path: &str, limit: usize) -> String {
    let stem = path.strip_suffix(".pdf").unwrap_or(path);
    let parts: Vec<_> = stem.split('/').map(|part| shorten(part, limit)).collect();
    format!("{}.pdf", parts.join("/"))
}

/// The path of an invoice in the package of a booking month, below the folder of that month.
/// `paid` is the exact amount paid in the month, and negative for a refund.
pub fn booking_path(
    doc: &crate::model::Document,
    date: NaiveDate,
    paid: &str,
    pattern: &crate::model::ExportPattern,
    classification: &crate::classification::Classification,
) -> anyhow::Result<String> {
    let mut vars = export_vars(doc);
    // A long name must not push the amount out of the filename.
    vars["vendor"] = shorten(&value_to_text(&vars["vendor"]), 120).into();
    if NaiveDate::parse_from_str(&doc.date, "%Y-%m-%d").is_err() {
        // `export_vars` uses today, which would change the path with every export.
        for key in ["year", "month", "day", "quarter"] {
            vars[key] = "undated".into();
        }
    }
    vars["bookingDate"] = date.to_string().into();
    vars["bookingPeriod"] = date.format("%Y-%m").to_string().into();
    vars["bookingYear"] = date.format("%Y").to_string().into();
    vars["bookingMonth"] = date.format("%m").to_string().into();
    vars["bookingDay"] = date.format("%d").to_string().into();
    // The cleanup of separators would drop a minus sign, and a refund would look like a payment.
    vars["paidAmount"] = match paid.strip_prefix('-') {
        Some(refund) => format!("refund-{refund}"),
        None => paid.to_owned(),
    }
    .into();
    let path = render_path(doc, vars, pattern, classification)?;
    // Leaves room for the invoice ID after a collision.
    Ok(shorten_parts(&path, 200))
}

/// At most `limit` bytes, without splitting a character.
fn shorten(text: &str, limit: usize) -> &str {
    let mut end = text.len().min(limit);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].trim_end()
}

fn render_path(
    doc: &crate::model::Document,
    mut vars: Value,
    pattern: &crate::model::ExportPattern,
    classification: &crate::classification::Classification,
) -> anyhow::Result<String> {
    validate_groups(pattern, classification)?;
    vars["groups"] = classification
        .groups
        .iter()
        .map(|g| {
            if g.shared {
                return (g.id.clone(), crate::shares::FOLDER.into());
            }
            let name = g
                .tag
                .as_ref()
                .map(|t| clean_segments(&safe_name(&t.name)))
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| "Unassigned".into());
            (g.id.clone(), Value::String(name))
        })
        .collect::<serde_json::Map<String, Value>>()
        .into();
    let sub = pattern.sub_path_pattern.trim();
    let file = pattern.file_pattern.trim().replace(['/', '\\'], "-");
    let path = if sub.is_empty() && file.is_empty() {
        render_pattern("{{vendor}}/{{invoiceId}}", &vars)
    } else {
        let inv = value_to_text(&vars["invoiceId"]);
        let fallback = if inv == doc.id {
            safe_name(&inv)
        } else {
            safe_name(&format!("{}_{}", inv, doc.id))
        };
        let f = render_pattern(&file, &vars);
        [
            render_pattern(sub, &vars),
            if f.is_empty() { fallback } else { f },
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("/")
    };
    if path.split('/').any(|s| s == "..") {
        anyhow::bail!("Relative export path cannot traverse parent directories");
    }
    Ok(format!("{path}.pdf"))
}

/// Parse an amount like "€1,234.56", "1.234,56 EUR", "-$12", "USD 9.99".
/// Returns (amount, currency code).
pub fn parse_amount(raw: &str) -> Option<(f64, Option<String>)> {
    let s = raw.trim().replace(['\u{a0}', '\u{202f}'], " ");
    if s.is_empty() {
        return None;
    }
    static CODE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b([A-Z]{3})\b").unwrap());
    let mut currency = CODE_RE.captures(&s).map(|c| c[1].to_string());
    if currency.is_none() {
        for (sym, code) in [
            ("€", "EUR"),
            ("£", "GBP"),
            ("CHF", "CHF"),
            ("¥", "JPY"),
            ("₹", "INR"),
            ("zł", "PLN"),
            ("kr", "SEK"),
            ("R$", "BRL"),
            ("A$", "AUD"),
            ("C$", "CAD"),
            ("$", "USD"),
        ] {
            if s.contains(sym) {
                currency = Some(code.to_string());
                break;
            }
        }
    }
    // "12,-" has a dash instead of the cents. Accountants write a negative amount in brackets,
    // with at most a currency code or symbol in front.
    static CENTS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\d[.,]\s*[-\u{2013}\u{2014}\u{2212}]+").unwrap());
    static BRACKETS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:[A-Z]{2,3})?[^\p{L}\d(]*\([^\d()]*\d[\d.,' ’]*[^\d()]*\)").unwrap()
    });
    let negative = CENTS.replace_all(&s, "").contains(['-', '\u{2212}'])
        || s.starts_with('\u{2013}')
        || BRACKETS.is_match(&s);
    static NUM_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d[\d.,' ’]*").unwrap());
    let m = NUM_RE.find(&s)?;
    let mut n: String = m
        .as_str()
        .trim()
        .chars()
        .filter(|c| !matches!(c, ' ' | '\'' | '’'))
        .collect();
    // The last separator followed by 1 or 2 digits is the decimal separator.
    let last_sep = n.rfind(['.', ',']);
    if let Some(i) = last_sep {
        let decimals = n.len() - i - 1;
        if decimals == 1 || decimals == 2 {
            let (int, dec) = n.split_at(i);
            n = format!("{}.{}", int.replace(['.', ','], ""), &dec[1..]);
        } else {
            n = n.replace(['.', ','], "");
        }
    }
    let v: f64 = n.parse().ok()?;
    Some((if negative { -v } else { v }, currency))
}

/// Parse dates such as "2024-03-01", "01.03.2024", "Mar 1, 2024", "1 March 2024", "03/01/2024"
/// (month first) or a Unix timestamp. Returns YYYY-MM-DD.
pub fn parse_date(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(n) = s.parse::<i64>() {
        let secs = if n > 100_000_000_000 { n / 1000 } else { n };
        if secs > 100_000_000 {
            return Utc
                .timestamp_opt(secs, 0)
                .single()
                .map(|d| d.format("%Y-%m-%d").to_string());
        }
    }
    if let Ok(d) = chrono::DateTime::parse_from_rfc3339(s) {
        return Some(d.format("%Y-%m-%d").to_string());
    }
    if let Ok(d) = chrono::DateTime::parse_from_rfc2822(s) {
        return Some(d.format("%Y-%m-%d").to_string());
    }
    static ISO: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(\d{4})-(\d{1,2})-(\d{1,2})").unwrap());
    if let Some(c) = ISO.captures(s) {
        return ymd(&c[1], &c[2], &c[3]);
    }
    static DOTTED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(\d{1,2})\.\s?(\d{1,2})\.\s?(\d{2,4})").unwrap());
    if let Some(c) = DOTTED.captures(s) {
        return ymd(&year4(&c[3]), &c[2], &c[1]);
    }
    static SLASHED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(\d{1,2})/(\d{1,2})/(\d{2,4})").unwrap());
    if let Some(c) = SLASHED.captures(s) {
        let a: u32 = c[1].parse().ok()?;
        let (m, d) = if a > 12 {
            (&c[2], &c[1])
        } else {
            (&c[1], &c[2])
        };
        return ymd(&year4(&c[3]), m, d);
    }
    let lower = s.to_lowercase();
    let months = [
        ["jan", "jän"],
        ["feb", "februar"],
        ["mar", "märz"],
        ["apr", "april"],
        ["may", "mai"],
        ["jun", "juni"],
        ["jul", "juli"],
        ["aug", "august"],
        ["sep", "september"],
        ["oct", "okt"],
        ["nov", "november"],
        ["dec", "dez"],
    ];
    static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([a-zäöü]{3,})").unwrap());
    let mut month = None;
    for w in WORD.find_iter(&lower) {
        let w = w.as_str();
        if let Some(i) = months.iter().position(|m| {
            w.starts_with(m[0]) || w.starts_with(m[1]) || (m[0] == "mar" && w.starts_with("mär"))
        }) {
            month = Some(i as u32 + 1);
            break;
        }
    }
    if let Some(m) = month {
        static NUMBERS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+").unwrap());
        let nums: Vec<u32> = NUMBERS
            .find_iter(&lower)
            .filter_map(|x| x.as_str().parse().ok())
            .collect();
        let year = nums.iter().find(|n| **n > 1900).copied();
        let day = nums
            .iter()
            .find(|n| **n >= 1 && **n <= 31)
            .copied()
            .unwrap_or(1);
        if let Some(y) = year {
            return NaiveDate::from_ymd_opt(y as i32, m, day)
                .map(|d| d.format("%Y-%m-%d").to_string());
        }
    }
    for f in ["%Y-%m-%dT%H:%M:%S", "%Y-%m-%d %H:%M:%S"] {
        if let Ok(d) = NaiveDateTime::parse_from_str(s, f) {
            return Some(d.format("%Y-%m-%d").to_string());
        }
    }
    None
}

fn year4(y: &str) -> String {
    if y.len() == 2 {
        format!("20{y}")
    } else {
        y.to_string()
    }
}

fn ymd(y: &str, m: &str, d: &str) -> Option<String> {
    NaiveDate::from_ymd_opt(y.parse().ok()?, m.parse().ok()?, d.parse().ok()?)
        .map(|d| d.format("%Y-%m-%d").to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pattern_text_becomes_a_windows_name() {
        assert_eq!(for_windows("Acme: 7.pdf"), "Acme_ 7.pdf");
        assert_eq!(for_windows("D:"), "D_");
        assert_eq!(for_windows("nul.pdf"), "_nul.pdf");
        assert_eq!(for_windows("Müller & Co.pdf"), "Müller & Co.pdf");
    }

    #[test]
    fn device_names_of_windows_are_recognized() {
        for name in ["NUL", "nul.pdf", "Con .pdf", "COM1.a.pdf", "lpt9"] {
            assert!(is_device(name), "{name}");
        }
        for name in [
            "Console.pdf",
            "COM.pdf",
            "COM10.pdf",
            "COM0",
            "Nul-1.pdf",
            "2026",
        ] {
            assert!(!is_device(name), "{name}");
        }
    }

    #[test]
    fn export_names_fit_a_path_component() {
        let doc: crate::model::Document = serde_json::from_value(serde_json::json!({
            "id":"inv", "org_id":"o", "type":"invoice", "date":"2026-12-01", "provider":"email",
            "pdf_file":"", "created_at":"2026-12-01T00:00:00Z",
            "metadata":{"file_name": format!("a{}.pdf", "ü".repeat(126))}
        }))
        .unwrap();
        let pattern = crate::model::ExportPattern {
            sub_path_pattern: "{{year}}/{{invoiceId}}-{{invoiceId}}".into(),
            file_pattern: "{{invoiceId}} {{amount}}".into(),
        };
        let state = crate::model::State::default();
        let catalog = crate::tags::Catalog::of(&state);
        let classification = crate::classification::Classification::of(catalog, &doc);
        let path = export_path(&doc, &pattern, &classification).unwrap();
        let parts: Vec<_> = path.split('/').collect();
        assert_eq!((parts.len(), parts[0]), (3, "2026"));
        assert!(parts.iter().all(|part| part.len() <= 255));
        assert!(parts[2].starts_with("aüü") && parts[2].ends_with("ü.pdf"));
    }

    #[test]
    fn a_missing_invoice_number_falls_back_to_the_file_name() {
        let mut doc: crate::model::Document = serde_json::from_value(serde_json::json!({
            "id":"inv", "org_id":"o", "type":"invoice", "date":"2026-12-01", "provider":"local",
            "pdf_file":"", "created_at":"2026-12-01T00:00:00Z", "metadata":{"file_name":"Rechnung 12.PDF"}
        }))
        .unwrap();
        assert_eq!(export_vars(&doc)["invoiceId"], "Rechnung 12");
        doc.metadata.clear();
        assert_eq!(export_vars(&doc)["invoiceId"], "inv");
    }

    #[test]
    fn classified_patterns_use_stable_groups_and_safe_effective_names() {
        use crate::{classification::Classification, model::*, tags::Catalog};
        let mut s = State::default();
        let g =
            crate::tags::create_group(&mut s, "o", "Cost center", Requirement::Warning).unwrap();
        let t = crate::tags::create_tag(&mut s, "o", "../Ops/West", Some(&g.id)).unwrap();
        let mut d: Document = serde_json::from_value(serde_json::json!({
            "id":"inv", "org_id":"o", "type":"invoice", "date":"2026-12-01",
            "vendor":"Acme", "invoice_id":"42", "provider":"local", "pdf_file":"",
            "created_at":"2026-12-01T00:00:00Z"
        }))
        .unwrap();
        d.tags.manual.push(t.id.clone());
        let p = ExportPattern {
            sub_path_pattern: format!("{{{{groups.{}}}}}/{{{{year}}}}", g.id),
            file_pattern: "{{invoiceId}}".into(),
        };
        let c = Classification::of(Catalog::of(&s), &d);
        assert_eq!(export_path(&d, &p, &c).unwrap(), "Ops_West/2026/42.pdf");
        s.tag_groups[0].name = "Renamed".into();
        s.tags[0].name = "---".into();
        let c = Classification::of(Catalog::of(&s), &d);
        assert_eq!(export_path(&d, &p, &c).unwrap(), "Unassigned/2026/42.pdf");
        d.tags.manual.clear();
        let c = Classification::of(Catalog::of(&s), &d);
        assert_eq!(export_path(&d, &p, &c).unwrap(), "Unassigned/2026/42.pdf");
        s.tag_groups.clear();
        let c = Classification::of(Catalog::of(&s), &d);
        assert!(export_path(&d, &p, &c).is_err());
    }

    #[test]
    fn booking_paths_name_the_payment_and_stay_inside_their_folder() {
        use crate::{classification::Classification, model::*, tags::Catalog};
        let mut s = State::default();
        let g =
            crate::tags::create_group(&mut s, "o", "Cost center", Requirement::Optional).unwrap();
        let t = crate::tags::create_tag(&mut s, "o", "../House 1", Some(&g.id)).unwrap();
        let mut d: Document = serde_json::from_value(serde_json::json!({
            "id":"inv", "org_id":"o", "type":"invoice", "date":"",
            "vendor":"A/B: Ltd.", "invoice_id":"42", "provider":"local", "pdf_file":"",
            "created_at":"2026-12-01T00:00:00Z", "tags": {"manual": [t.id]}
        }))
        .unwrap();
        let pattern = |sub: &str, file: &str| ExportPattern {
            sub_path_pattern: sub.into(),
            file_pattern: file.into(),
        };
        let p = pattern(
            &format!("{{{{groups.{}}}}}", g.id),
            "{{bookingDate}}_{{vendor}}_{{paidAmount}}",
        );
        let c = Classification::of(Catalog::of(&s), &d);
        let day = NaiveDate::from_ymd_opt(2026, 12, 3).unwrap();
        let path = |d: &Document, paid: &str, p: &ExportPattern| {
            booking_path(d, day, paid, p, &c).unwrap()
        };
        assert_eq!(
            path(&d, "184.20", &p),
            "House 1/2026-12-03_A_B Ltd_184.20.pdf"
        );
        // A refund must not look like a payment.
        assert!(path(&d, "-20.00", &p).ends_with("_refund-20.00.pdf"));
        // Today's date would give another path tomorrow.
        assert_eq!(
            path(&d, "1.00", &pattern("{{year}}", "{{invoiceId}}")),
            "undated/42.pdf"
        );
        d.vendor = "ü".repeat(300);
        let long = path(&d, "184.20", &p);
        assert!(long.ends_with("_184.20.pdf") && long.len() < 200, "{long}");
        // An export by invoice date has no booking.
        assert!(reject_booking_vars(&p).is_err());
        assert!(reject_booking_vars(&pattern("{{year}}", "{{amount}}")).is_ok());
    }

    #[test]
    fn amounts() {
        assert_eq!(
            parse_amount("€1,234.56"),
            Some((1234.56, Some("EUR".into())))
        );
        assert_eq!(
            parse_amount("1.234,56 EUR"),
            Some((1234.56, Some("EUR".into())))
        );
        assert_eq!(parse_amount("$12"), Some((12.0, Some("USD".into()))));
    }
    #[test]
    fn negative_amounts() {
        for (text, amount) in [
            ("-€5.00", -5.0),
            ("5,00- EUR", -5.0),
            ("EUR -5,00", -5.0),
            ("\u{2212}5,00 €", -5.0),
            ("5,00\u{2212}", -5.0),
            ("\u{2013} 5,00 €", -5.0),
            ("kr. -125,00", -125.0),
            ("Fr. -5.00", -5.0),
            ("(5.00) EUR", -5.0),
            ("EUR (5.00)", -5.0),
            ("($5.00)", -5.0),
            // A dash instead of the cents is no minus.
            ("€ 12,-", 12.0),
            ("12,\u{2013} €", 12.0),
            ("12.-- CHF", 12.0),
            ("-12,- €", -12.0),
            ("5.00 (2 items)", 5.0),
            ("Paid ($20.00)", 20.0),
            ("Pro (€20.00)", 20.0),
            ("Abo (20,00 €)", 20.0),
            ("US$ (5.00)", -5.0),
            ("5.00 (incl. VAT)", 5.0),
        ] {
            assert_eq!(parse_amount(text).map(|a| a.0), Some(amount), "{text}");
        }
    }
    #[test]
    fn dates() {
        assert_eq!(parse_date("01.03.2024").as_deref(), Some("2024-03-01"));
        assert_eq!(parse_date("Mar 5, 2024").as_deref(), Some("2024-03-05"));
        assert_eq!(parse_date("3. Oktober 2026").as_deref(), Some("2026-10-03"));
        assert_eq!(
            parse_date("2024-03-05T10:00:00Z").as_deref(),
            Some("2024-03-05")
        );
    }
}
