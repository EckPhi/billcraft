//! Conservative printed-form interpretation shared by geometry-only OCR providers.
//! No invoice-total fallback, cross-form matching or second cloud request.
use super::*;
use anyhow::{ensure, Result};

#[derive(Clone, Debug)]
pub struct Line {
    pub text: String,
    pub region: Option<[f64; 4]>,
}
#[derive(Clone, Debug)]
pub struct Page {
    pub number: u32,
    pub lines: Vec<Line>,
}
fn label_key(s: &str) -> String {
    s.to_lowercase()
        .replace('ä', "ae")
        .replace('ö', "oe")
        .replace('ü', "ue")
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}
pub(crate) fn form(s: &str) -> bool {
    matches!(
        label_key(s).as_str(),
        "zahlungsanweisung" | "zahlschein" | "erlagschein" | "paymentslip" | "banktransferform"
    )
}
pub(crate) fn invoice(s: &str) -> bool {
    let key = label_key(s);
    [
        "rechnungsnummer",
        "rechnungnr",
        "invoiceno",
        "invoicenumber",
        "invoicetotal",
        "rechnungsbetrag",
    ]
    .iter()
    .any(|prefix| key.starts_with(prefix))
        || matches!(key.as_str(), "rechnung" | "invoice")
}
pub(crate) fn field(s: &str) -> Option<&'static str> {
    match label_key(s).as_str() {
        "empfaenger"
        | "empfaengerin"
        | "zahlungsempfaenger"
        | "zahlungsempfaengerin"
        | "beguenstigter"
        | "payee"
        | "beneficiary" => Some("payee"),
        "iban" | "empfaengeriban" => Some("iban"),
        "bic" | "swift" | "swiftbic" | "swiftbiccode" => Some("bic"),
        "betrag" | "zahlbetrag" | "zuzahlen" | "amount" | "amounttopay" | "paymentamount" => {
            Some("amount")
        }
        "waehrung" | "currency" => Some("currency"),
        "zahlungsreferenz" | "referenz" | "paymentreference" | "reference" => Some("reference"),
        "verwendungszweck" | "zahlungszweck" | "remittance" | "remittancetext" => {
            Some("remittance")
        }
        _ => None,
    }
}
pub(super) fn amount_currency(raw: &str) -> (&str, Option<&str>) {
    let raw = raw.trim();
    for code in ["EUR", "€", "USD", "GBP", "CHF"] {
        if let Some(value) = raw.strip_prefix(code) {
            return (value.trim(), Some(code));
        }
        if let Some(value) = raw.strip_suffix(code) {
            return (value.trim(), Some(code));
        }
    }
    (raw, None)
}
pub(super) fn candidate(
    field: &str,
    raw: &str,
    quote: &str,
    page: u32,
    region: Option<[f64; 4]>,
) -> Candidate {
    let mut c = Candidate::printed(
        if raw.trim().is_empty() {
            "blank"
        } else {
            "value"
        },
        raw.trim(),
        quote,
        page,
    );
    c.evidence.region = region;
    if c.state == "value" {
        c.value = normalize(field, raw);
        if c.value.is_none() {
            c.state = "invalid".into();
        }
    }
    c
}
pub(super) fn insert(instruction: &mut Instruction, name: &str, c: Candidate) {
    if let Some(prior) = instruction.printed.get_mut(name) {
        if prior.value != c.value || prior.state != c.state {
            prior.state = "unsupported".into();
            prior.value = None;
            instruction.warnings.push(format!(
                "Multiple printed {name} values; verify original form"
            ));
        }
    } else {
        instruction.printed.insert(name.into(), c);
    }
}
pub(crate) const SECTION_BREAK: &str = "\0";

pub fn analyze(pages: Vec<Page>, expected: u32, model: String) -> Result<Analysis> {
    ensure!(
        (1..=20).contains(&expected) && pages.len() <= 20,
        "Invalid OCR page coverage"
    );
    let mut numbers = std::collections::BTreeSet::new();
    let mut result = Analysis {
        classification: "uncertain".into(),
        pages: expected,
        partial: false,
        model,
        instructions: vec![],
        detailed_invoice: Default::default(),
        qr_locations: Vec::new(),
        invoice: Default::default(),
        warnings: vec!["Printed fields are interpreted from recognized form labels. Unfamiliar layouts require manual review.".into()],
    };
    let mut has_invoice = false;
    for page in &pages {
        ensure!(
            (1..=expected).contains(&page.number) && numbers.insert(page.number),
            "Invalid or repeated OCR page"
        );
        ensure!(
            page.lines.len() <= 10_000 && page.lines.iter().all(|l| l.text.len() <= 4096),
            "OCR page exceeds text limits"
        );
        let headings: Vec<_> = page
            .lines
            .iter()
            .enumerate()
            .filter(|(_, l)| form(&l.text))
            .map(|(i, _)| i)
            .collect();
        has_invoice |= page.lines.iter().any(|line| invoice(&line.text));
        if page.lines.iter().all(|l| l.text.trim().is_empty()) {
            result.partial = true;
        }
        for (index, start) in headings.iter().copied().enumerate() {
            let section_end = headings.get(index + 1).copied().unwrap_or(page.lines.len());
            let end = (start + 1..section_end)
                .find(|i| invoice(&page.lines[*i].text) || page.lines[*i].text == SECTION_BREAK)
                .unwrap_or(section_end);
            let mut instruction =
                Instruction::new(page.number, page.lines[start].text.trim().into());
            instruction.evidence.region = page.lines[start].region;
            let lines = &page.lines[start + 1..end];
            for (line_index, line) in lines.iter().enumerate() {
                let (label, value) = line
                    .text
                    .split_once(':')
                    .map(|(l, v)| (l, v.trim()))
                    .unwrap_or((line.text.trim(), ""));
                let Some(name) = field(label) else {
                    continue;
                };
                // Line proximity cannot distinguish a value box from adjacent form text.
                // Structured table rows arrive as a single label/value line.
                let unresolved_value = value.is_empty()
                    && lines.get(line_index + 1).is_some_and(|next| {
                        let label = next.text.split(':').next().unwrap_or("").trim();
                        !next.text.trim().is_empty()
                            && field(label).is_none()
                            && ![
                                "unterschrift",
                                "signature",
                                "bic",
                                "kontoinhaber",
                                "auftraggeber",
                            ]
                            .iter()
                            .any(|prefix| label_key(label).starts_with(prefix))
                    });
                let quote = &line.text;
                let region = line.region;
                if unresolved_value {
                    let mut field = Candidate::printed("unreadable", "", quote, page.number);
                    field.evidence.region = region;
                    insert(&mut instruction, name, field);
                    continue;
                }
                if name == "amount" {
                    let (amount, currency) = amount_currency(value);
                    insert(
                        &mut instruction,
                        name,
                        candidate(name, amount, quote, page.number, region),
                    );
                    if let Some(currency) = currency {
                        insert(
                            &mut instruction,
                            "currency",
                            candidate("currency", currency, quote, page.number, region),
                        );
                    }
                } else {
                    insert(
                        &mut instruction,
                        name,
                        candidate(name, value, quote, page.number, region),
                    );
                }
            }
            for name in FIELDS {
                instruction
                    .printed
                    .entry(name.to_string())
                    .or_insert_with(|| Candidate::printed("absent", "", "", page.number));
            }
            if headings.len() > 1 {
                for c in instruction
                    .printed
                    .values_mut()
                    .filter(|c| c.state == "value")
                {
                    c.state = "unsupported".into();
                    c.value = None;
                }
                instruction.warnings.push("Multiple forms share this page; map fields manually to avoid combining payment instructions".into());
            }
            instruction.bind_identity();
            result.instructions.push(instruction);
        }
    }
    result.partial |= numbers.len() != expected as usize;
    result.classification = if result.partial {
        "uncertain"
    } else if result.instructions.is_empty() {
        if has_invoice {
            "ordinary_invoice"
        } else {
            "uncertain"
        }
    } else if has_invoice {
        "attached_slip"
    } else {
        "standalone_slip"
    }
    .into();
    if !result.partial && result.classification != "standalone_slip" {
        result.invoice = super::invoice::from_layout(&pages);
        result.detailed_invoice = super::invoice::details_from_layout(&pages);
        result
            .instructions
            .extend(super::invoice::payment_from_layout(&pages));
        super::invoice::enforce_invoice_transfer_amounts(&mut result);
    }
    Ok(result)
}
/// Normalize provider polygon coordinates; malformed coordinates yield page-only evidence.
pub fn bounds(points: &[(f64, f64)], width: f64, height: f64) -> Option<[f64; 4]> {
    if points.len() < 2 || width <= 0. || height <= 0. {
        return None;
    }
    let region = [
        points
            .iter()
            .map(|p| p.0 / width)
            .fold(f64::INFINITY, f64::min),
        points
            .iter()
            .map(|p| p.1 / height)
            .fold(f64::INFINITY, f64::min),
        points
            .iter()
            .map(|p| p.0 / width)
            .fold(f64::NEG_INFINITY, f64::max),
        points
            .iter()
            .map(|p| p.1 / height)
            .fold(f64::NEG_INFINITY, f64::max),
    ];
    (region
        .iter()
        .all(|v| v.is_finite() && (0. ..=1.).contains(v))
        && region[0] < region[2]
        && region[1] < region[3])
        .then_some(region)
}
