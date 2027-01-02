//! The QR code to pay an invoice: an EPC QR code (EPC069-12) for a SEPA credit transfer. BillCraft only
//! draws it. A person scans it and pays with their bank.
use super::{normalize, qr};
use anyhow::Result;
use std::collections::BTreeMap;

/// What the code contains.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Transfer {
    pub payee: String,
    pub iban: String,
    pub bic: Option<String>,
    /// In euros.
    pub amount: String,
    pub reference: Option<String>,
    pub remittance: Option<String>,
}

/// What the ERP still has open, in euros.
#[derive(Clone, Copy)]
pub struct Open<'a> {
    pub amount: &'a str,
    /// A part of the invoice is settled already.
    pub part: bool,
}

type Fields = BTreeMap<String, Option<String>>;

const EEA: &[&str] = &[
    "AT", "BE", "BG", "CY", "CZ", "DE", "DK", "EE", "ES", "FI", "FR", "GR", "HR", "HU", "IE", "IS",
    "IT", "LI", "LT", "LU", "LV", "MT", "NL", "NO", "PL", "PT", "RO", "SE", "SI", "SK",
];
/// Other countries that take part in SEPA. A transfer to them needs the BIC.
const OTHER_SEPA: &[&str] = &[
    "AD", "AL", "CH", "GB", "GI", "MC", "MD", "ME", "MK", "RS", "SM", "VA",
];

/// Whether a transfer in euros can reach the account.
pub fn in_sepa(iban: &str) -> bool {
    let country = iban.get(..2).unwrap_or_default();
    EEA.contains(&country) || OTHER_SEPA.contains(&country)
}

/// The transfer from the payment values that a person saved, or what speaks against it. `currency` is
/// the one of the invoice.
pub fn transfer(
    fields: &Fields,
    currency: Option<&str>,
    open: Option<Open>,
) -> std::result::Result<Transfer, Vec<String>> {
    // Without a saved choice, the IBAN is only a suggestion from the document.
    if !fields.contains_key("iban") {
        return Err(vec!["The IBAN is not confirmed yet.".into()]);
    }
    let saved = |name: &str| fields.get(name).and_then(Option::as_deref);
    let value = |name: &str| saved(name).and_then(|raw| normalize(name, raw));
    let mut problems = Vec::new();
    let mut need = |name: &str, label: &str| {
        let found = value(name);
        if found.is_none() {
            problems.push(match saved(name) {
                Some(_) => format!("The {label} is not valid."),
                None => format!("The {label} is missing."),
            });
        }
        found.unwrap_or_default()
    };
    let payee = need("payee", "payee");
    let iban = need("iban", "IBAN");
    // Never more than a person confirmed, and never more than the ERP has open.
    let amount = match open {
        Some(open) if open.part && saved("amount").is_none() => {
            cents(open.amount).unwrap_or_default()
        }
        Some(open) => {
            let amount = need("amount", "amount to pay");
            match cents(open.amount) {
                _ if amount.is_empty() => amount,
                Some(open) if above(&amount, &open) => open,
                Some(_) => amount,
                None => String::new(),
            }
        }
        None => need("amount", "amount to pay"),
    };
    // Two saved values can differ, and the one of the payment decides.
    match value("currency").or_else(|| currency.and_then(|raw| normalize("currency", raw.trim()))) {
        None => problems.push("The currency is missing.".into()),
        Some(currency) if currency != "EUR" => problems.push(format!(
            "The amount is in {currency}, and only euros can be transferred this way."
        )),
        Some(_) => {}
    }
    let country = iban.get(..2).unwrap_or_default();
    let bic = value("bic");
    if OTHER_SEPA.contains(&country) && bic.is_none() {
        problems.push("The BIC is missing. This country needs one.".into());
    } else if !iban.is_empty() && !in_sepa(&iban) {
        problems.push("The account is in a country outside SEPA.".into());
    }
    if payee.chars().count() > 70 {
        problems.push("The payee is longer than 70 characters.".into());
    }
    let entered = open.is_some_and(|open| cents(open.amount).is_none()) || !amount.is_empty();
    if entered && !qr::valid_amount(&amount, false) {
        problems.push("The amount to pay is not valid.".into());
    }
    // The code has room for one of them. The reference is what the payee looks for.
    let reference = value("reference")
        .filter(|text| !text.is_empty())
        .map(compact);
    let remittance = value("remittance").filter(|text| !text.is_empty() && reference.is_none());
    if remittance
        .as_ref()
        .is_some_and(|text| text.chars().count() > 140)
    {
        problems.push("The remittance text is longer than 140 characters.".into());
    }
    let transfer = Transfer {
        payee,
        iban,
        bic,
        amount,
        reference,
        remittance,
    };
    if problems.is_empty() {
        problems.extend(transfer.problem());
    }
    if problems.is_empty() {
        Ok(transfer)
    } else {
        Err(problems)
    }
}

/// A creditor reference is printed in groups of four, which are not part of it.
fn compact(reference: String) -> String {
    let joined: String = reference.split_whitespace().collect();
    let creditor = joined
        .get(..2)
        .is_some_and(|s| s.eq_ignore_ascii_case("RF"));
    if creditor && qr::valid_reference(&joined) {
        joined.to_ascii_uppercase()
    } else {
        reference
    }
}

/// Compares two amounts with two decimals.
pub fn above(a: &str, b: &str) -> bool {
    let key = |amount: &str| {
        let digits = amount.trim_start_matches('0').to_owned();
        (digits.len(), digits)
    };
    key(a) > key(b)
}

/// An exact amount with two decimals. The ERP can report more, but only zeros can be left out.
pub fn cents(amount: &str) -> Option<String> {
    let (whole, fraction) = amount.split_once('.').unwrap_or((amount, ""));
    let fraction = fraction.trim_end_matches('0');
    (fraction.len() <= 2).then(|| format!("{whole}.{fraction:0<2}"))
}

impl Transfer {
    fn payload(&self) -> String {
        let text = |value: &Option<String>| value.clone().unwrap_or_default();
        // UTF-8, and version 2, where the BIC is optional.
        let lines = [
            "BCD".to_owned(),
            "002".to_owned(),
            "1".to_owned(),
            "SCT".to_owned(),
            text(&self.bic),
            self.payee.clone(),
            self.iban.clone(),
            format!("EUR{}", self.amount),
            String::new(),
            text(&self.reference),
            text(&self.remittance),
        ];
        lines.join("\n").trim_end_matches('\n').to_owned()
    }

    /// Why BillCraft itself would not accept the code.
    fn problem(&self) -> Option<String> {
        let parts = [
            Some(&self.payee),
            self.reference.as_ref(),
            self.remittance.as_ref(),
        ];
        let names = ["payee", "reference", "remittance text"];
        for (text, name) in parts.into_iter().zip(names) {
            if text.is_some_and(|text| text.chars().any(char::is_control)) {
                return Some(format!(
                    "The {name} has characters that a code cannot have."
                ));
            }
        }
        if self
            .reference
            .as_deref()
            .is_some_and(|text| !qr::valid_reference(text))
        {
            return Some(
                "The structured reference is not valid. If it is just text, save it as the remittance text."
                    .into(),
            );
        }
        let payload = self.payload();
        if payload.len() > qr::MAX_EPC {
            return Some("The payee and the text are too long for a code.".into());
        }
        let read = qr::check_epc(&payload);
        read.err()
            .map(|error| format!("The code is not valid: {error}."))
    }

    fn symbol(&self) -> Result<zxingcpp::Barcode> {
        // As bytes and without a mark for the encoding, because the content names it. Level M is
        // part of the standard.
        let code = zxingcpp::create(zxingcpp::BarcodeFormat::QRCode)
            .options("ecLevel=M,eci=0")
            .from_slice(self.payload())?;
        Ok(code)
    }

    pub fn svg(&self) -> Result<String> {
        let options = zxingcpp::write().add_quiet_zones(true);
        Ok(self.symbol()?.to_svg_with(&options)?)
    }
}

#[cfg(test)]
mod tests;
