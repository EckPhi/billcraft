//! Invoice data that a supplier sends as XML: UN/CEFACT CII (ZUGFeRD, Factur-X, XRechnung) and UBL
//! (XRechnung, Peppol). The files come from strangers, so reading them is limited in every way.
use anyhow::{bail, ensure, Context, Result};
use roxmltree::{Document as Xml, Node, ParsingOptions};
use serde::{Deserialize, Serialize};

/// Invoices with attachments inside can be large, but not this large.
pub const MAX_BYTES: usize = 10 << 20;
const MAX_NODES: u32 = 500_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Invoice,
    CreditNote,
    /// Not a demand for payment.
    ProForma,
}

/// What an e-invoice says, as far as BillCraft uses it. Amounts and dates are normalised.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EInvoice {
    pub kind: Kind,
    /// Which standard it follows, for people.
    pub format: String,
    pub number: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtotal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payable: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supplier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vat_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipient: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<String>,
    /// Who gets the money, if it is not the supplier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payee: Option<String>,
    /// The codes for the payment means (UNTDID 4461).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub means: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<Account>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// The invoice that a credit note corrects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credited_invoice: Option<String>,
    /// The cash discount and its last day, if there is exactly one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discount: Option<(String, String)>,
    /// There is one with several steps, for a part of the total or without a clear last day.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unclear_discount: bool,
    /// First and last day that the invoice is for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period: Option<(String, String)>,
    /// What is billed, for the preview. Long invoices are cut.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<Item>,
}

const MAX_ITEMS: usize = 200;
const MAX_ACCOUNTS: usize = 10;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub iban: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bic: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<String>,
}

/// The invoice data that comes with a document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reading {
    Data(Box<EInvoice>),
    /// There is a file for it, but it cannot be read.
    Error(String),
}

impl Reading {
    pub fn of(xml: &[u8]) -> Self {
        match parse(xml) {
            Ok(data) => Self::Data(Box::new(data)),
            Err(error) => Self::Error(format!("{error:#}")),
        }
    }

    pub fn data(&self) -> Option<&EInvoice> {
        match self {
            Self::Data(data) => Some(data),
            Self::Error(_) => None,
        }
    }
}

/// Where the name of the format has to be. Some files start with a long comment.
const HEAD: usize = 64 << 10;

/// Whether the file claims to be an e-invoice, readable or not.
pub fn claims(xml: &[u8]) -> bool {
    let head = decode(&xml[..xml.len().min(HEAD)]);
    [
        "CrossIndustryInvoice",
        "CrossIndustryDocument",
        "ubl:schema:xsd:Invoice",
        "ubl:schema:xsd:CreditNote",
    ]
    .iter()
    .any(|name| head.contains(name))
}

/// Reads an e-invoice, or says why the file is none.
pub fn parse(xml: &[u8]) -> Result<EInvoice> {
    ensure!(xml.len() <= MAX_BYTES, "The XML file is too large");
    let text = decode(xml);
    ensure!(harmless(&text), "The XML file is broken or too complex");
    let options = ParsingOptions {
        // Without a DTD there are no entities that expand or open other files.
        allow_dtd: false,
        nodes_limit: MAX_NODES,
        ..ParsingOptions::default()
    };
    let xml = Xml::parse_with_options(&text, options).context("The XML cannot be read")?;
    let root = xml.root_element();
    let namespace = root.tag_name().namespace().unwrap_or_default();
    let found = match root.tag_name().name() {
        "CrossIndustryInvoice" if namespace.contains("CrossIndustryInvoice") => cii(root),
        "CrossIndustryDocument" if namespace.contains("CrossIndustryDocument") => cii(root),
        name @ ("Invoice" | "CreditNote")
            if namespace.contains("oasis:names:specification:ubl") =>
        {
            ubl(root, name == "CreditNote")
        }
        _ => bail!("The XML is not an e-invoice that BillCraft knows"),
    };
    ensure!(!found.number.is_empty(), "The e-invoice has no number");
    Ok(found)
}

/// The text in the encoding that the file names, UTF-8 if it names none.
fn decode(xml: &[u8]) -> String {
    let head = String::from_utf8_lossy(&xml[..xml.len().min(200)]);
    let named = head
        .split_once("encoding=")
        .and_then(|(_, rest)| rest.get(1..))
        .and_then(|rest| rest.split(['"', '\'']).next())
        .and_then(|name| encoding_rs::Encoding::for_label(name.as_bytes()))
        // The name could be read as ASCII, so this one is wrong.
        .filter(|name| ![encoding_rs::UTF_16LE, encoding_rs::UTF_16BE].contains(name));
    // A byte order mark wins over the name.
    let (text, ..) = named.unwrap_or(encoding_rs::UTF_8).decode(xml);
    text.into_owned()
}

/// The parser goes down one level at a time, compares the attributes of an element with each other,
/// and copies the namespaces in scope. So a small file could keep it busy for minutes or fill the
/// memory. Real invoices stay far below these limits.
fn harmless(text: &str) -> bool {
    const MAX_DEPTH: usize = 100;
    const MAX_ATTRIBUTES: usize = 200;
    const MAX_NAMESPACES: usize = 5_000_000;
    // The namespaces in scope of each open element.
    let mut scopes = vec![0_usize];
    let mut compared = 0;
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        rest = &rest[start + 1..];
        let special = [("!--", "-->"), ("![CDATA[", "]]>"), ("?", "?>")];
        if let Some((_, end)) = special.iter().find(|(start, _)| rest.starts_with(start)) {
            let Some(at) = rest.find(end) else {
                return false;
            };
            rest = &rest[at + end.len()..];
            continue;
        }
        let (mut quote, mut attributes) = (None, 0);
        let end = rest.bytes().position(|c| {
            match quote {
                Some(open) if open == c => quote = None,
                Some(_) => {}
                None if c == b'"' || c == b'\'' => quote = Some(c),
                None if c == b'=' => attributes += 1,
                None => return c == b'>',
            }
            false
        });
        let Some(end) = end else { return false };
        let tag = &rest[..end];
        rest = &rest[end + 1..];
        if tag.starts_with('/') {
            if scopes.len() > 1 {
                scopes.pop();
            }
            continue;
        }
        let own = tag.matches("xmlns").count();
        let scope = scopes.last().unwrap_or(&0) + own;
        // Each new one is compared with all others.
        compared += scope * (own + 1);
        if !tag.ends_with('/') {
            scopes.push(scope);
        }
        if attributes > MAX_ATTRIBUTES || compared > MAX_NAMESPACES || scopes.len() > MAX_DEPTH {
            return false;
        }
    }
    true
}

/// The first element at a path of local names.
fn at<'a, 'i>(node: Node<'a, 'i>, path: &[&str]) -> Option<Node<'a, 'i>> {
    all(node, path).into_iter().next()
}

fn all<'a, 'i>(node: Node<'a, 'i>, path: &[&str]) -> Vec<Node<'a, 'i>> {
    path.iter().fold(vec![node], |found, name| {
        let children = found.into_iter().flat_map(|node| node.children());
        children
            .filter(|child| child.tag_name().name() == *name)
            .collect()
    })
}

fn text_of(node: Node) -> Option<String> {
    let text = node
        .text()?
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    (!text.is_empty() && text.len() <= 256 && !text.chars().any(char::is_control)).then_some(text)
}

fn text(node: Node, path: &[&str]) -> Option<String> {
    all(node, path).into_iter().find_map(text_of)
}

/// An XML decimal always uses a point, so "1000.500" is no thousand separator.
fn amount(raw: Option<String>) -> Option<String> {
    let raw = raw?;
    let (sign, digits) = match raw.strip_prefix('-') {
        Some(digits) => ("-", digits),
        None => ("", raw.strip_prefix('+').unwrap_or(&raw)),
    };
    let (whole, part) = digits.split_once('.').unwrap_or((digits, ""));
    let number = |text: &str| text.bytes().all(|c| c.is_ascii_digit());
    if whole.is_empty() || whole.len() > 15 || part.len() > 10 || !number(whole) || !number(part) {
        return None;
    }
    let whole = whole.trim_start_matches('0');
    let whole = if whole.is_empty() { "0" } else { whole };
    let part = part.trim_end_matches('0');
    Some(format!("{sign}{whole}.{part:0<2}"))
}

/// A quantity without the zeros that `amount` adds.
fn decimal(raw: Option<String>) -> Option<String> {
    amount(raw).map(|value| value.trim_end_matches('0').trim_end_matches('.').to_owned())
}

fn date(raw: Option<String>) -> Option<String> {
    let raw = raw?;
    // UBL allows a time zone after the date.
    let day = raw.get(..10).filter(|_| raw.contains('-')).unwrap_or(&raw);
    ["%Y-%m-%d", "%Y%m%d"]
        .iter()
        .find_map(|format| chrono::NaiveDate::parse_from_str(day, format).ok())
        .filter(|day| (1900..2200).contains(&chrono::Datelike::year(day)))
        .map(|day| day.format("%Y-%m-%d").to_string())
}

/// Only with both days, in the right order.
fn period(start: Option<String>, end: Option<String>) -> Option<(String, String)> {
    date(start).zip(date(end)).filter(|(from, to)| from <= to)
}

/// The only cash discount for the whole total, and whether there is one that is not clear, such as a
/// percentage for another amount.
fn discount(
    mut terms: Vec<(Option<String>, Option<String>)>,
    notes: Vec<String>,
    issued: Option<&str>,
    total: Option<&str>,
) -> (Option<(String, String)>, bool) {
    // XRechnung writes "#SKONTO#TAGE=14#PROZENT=2.25#" into the text of the payment terms.
    static LINE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"#SKONTO#TAGE=(\d{1,3})#PROZENT=(\d{1,2}\.\d{2})#(?:BASISBETRAG=(-?\d+\.\d{2})#)?",
        )
        .expect("cash discount of XRechnung")
    });
    let issued: Option<chrono::NaiveDate> = issued.and_then(|day| day.parse().ok());
    let after = |days: &str| {
        let days = days.parse().ok().filter(|days| *days > 0)?;
        issued?.checked_add_days(chrono::Days::new(days))
    };
    for note in &notes {
        for line in LINE.captures_iter(note) {
            let basis = amount(line.get(3).map(|basis| basis.as_str().into()));
            let whole = basis.is_none() || basis.as_deref() == total;
            let until = after(&line[1]).filter(|_| whole);
            terms.push((Some(line[2].to_owned()), until.map(|day| day.to_string())));
        }
    }
    // "0.00" stands for the time without a discount.
    let none = |percent: &str| !percent.bytes().any(|digit| matches!(digit, b'1'..=b'9'));
    terms.retain(|(percent, _)| !percent.as_deref().is_some_and(none));
    let found = match &terms[..] {
        [(Some(percent), Some(until))] => {
            crate::invoice_details::Discount::of(&format!("{percent}%"))
                .map(|value| (value.text(), until.clone()))
        }
        _ => None,
    };
    let unclear = found.is_none() && !terms.is_empty();
    (found, unclear)
}

/// The cash discounts in the payment terms of CII.
fn cii_discounts(
    settlement: Node,
    issued: Option<&str>,
    total: Option<&str>,
) -> (Option<(String, String)>, bool) {
    let all_terms = all(settlement, &["SpecifiedTradePaymentTerms"]);
    let terms = all_terms.iter().flat_map(|terms| {
        all(*terms, &["ApplicableTradePaymentDiscountTerms"])
            .into_iter()
            .map(|discount| {
                let basis = text(discount, &["BasisAmount"]);
                let whole = basis.is_none() || amount(basis).as_deref() == total;
                let period = at(discount, &["BasisPeriodMeasure"]);
                let start = match at(discount, &["BasisDateTime"]) {
                    Some(start) => date(text(start, &["DateTimeString"])),
                    None => issued.map(str::to_owned),
                };
                let until = match period {
                    Some(period) => (period.attribute("unitCode") == Some("DAY"))
                        .then(|| text_of(period)?.parse().ok())
                        .flatten()
                        .filter(|days| *days > 0)
                        .zip(start.and_then(|day| day.parse::<chrono::NaiveDate>().ok()))
                        .and_then(|(days, day)| day.checked_add_days(chrono::Days::new(days)))
                        .map(|day| day.to_string()),
                    // The due date in the same terms is the one for the full amount.
                    None => None,
                };
                let percent = decimal(text(discount, &["CalculationPercent"]));
                (percent, until.filter(|_| whole))
            })
            .collect::<Vec<_>>()
    });
    let terms = terms.collect();
    let notes = all(settlement, &["SpecifiedTradePaymentTerms", "Description"]);
    let notes = notes.into_iter().filter_map(text_of).collect();
    discount(terms, notes, issued, total)
}

fn currency(raw: Option<String>) -> Option<String> {
    raw.filter(|code| code.len() == 3 && code.bytes().all(|c| c.is_ascii_uppercase()))
}

fn bank(field: &str, raw: Option<String>) -> Option<String> {
    crate::payment::normalize(field, &raw?)
}

fn means(means: Vec<Node>, code: &str) -> Vec<String> {
    let codes = means.into_iter().filter_map(|means| text(means, &[code]));
    codes.take(MAX_ACCOUNTS).collect()
}

fn accounts(means: Vec<Node>, iban: &[&str], bic: &[&str]) -> Vec<Account> {
    let mut found: Vec<Account> = Vec::new();
    for means in means {
        let Some(iban) = bank("iban", text(means, iban)) else {
            continue;
        };
        if found.len() < MAX_ACCOUNTS && found.iter().all(|known| known.iban != iban) {
            let bic = bank("bic", text(means, bic));
            found.push(Account { iban, bic });
        }
    }
    found
}

fn address(parts: [Option<String>; 5]) -> Option<String> {
    let [street, extra, code, city, country] = parts;
    let town: Vec<String> = [code, city].into_iter().flatten().collect();
    let town = Some(town.join(" ")).filter(|town| !town.is_empty());
    let parts: Vec<String> = [street, extra, town, country]
        .into_iter()
        .flatten()
        .collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// UNTDID 1001, as far as EN 16931 and its predecessors use it.
fn kind(code: Option<&str>) -> Kind {
    match code {
        Some(
            "81" | "83" | "261" | "262" | "296" | "308" | "381" | "396" | "420" | "458" | "532",
        ) => Kind::CreditNote,
        Some("325") => Kind::ProForma,
        _ => Kind::Invoice,
    }
}

fn format_name(profile: Option<&str>, other: &str) -> String {
    if profile.is_some_and(|profile| profile.to_lowercase().contains("xrechnung")) {
        "XRechnung".into()
    } else {
        other.into()
    }
}

fn cii(root: Node) -> EInvoice {
    let here = |path: &[&str]| text(root, path);
    // ZUGFeRD 1 used other names for the outer parts.
    let part = |names: &[&[&str]]| names.iter().find_map(|path| at(root, path)).unwrap_or(root);
    let document = part(&[&["ExchangedDocument"], &["HeaderExchangedDocument"]]);
    let trade = part(&[
        &["SupplyChainTradeTransaction"],
        &["SpecifiedSupplyChainTradeTransaction"],
    ]);
    let section = |names: &[&str]| {
        names
            .iter()
            .find_map(|name| at(trade, &[name]))
            .unwrap_or(trade)
    };
    let agreement = section(&[
        "ApplicableHeaderTradeAgreement",
        "ApplicableSupplyChainTradeAgreement",
    ]);
    let settlement = section(&[
        "ApplicableHeaderTradeSettlement",
        "ApplicableSupplyChainTradeSettlement",
    ]);
    let sums = [
        "SpecifiedTradeSettlementHeaderMonetarySummation",
        "SpecifiedTradeSettlementMonetarySummation",
    ]
    .iter()
    .find_map(|name| at(settlement, &[name]))
    .unwrap_or(settlement);
    let sum = |name: &str| amount(text(sums, &[name]));
    let seller = |path: &[&str]| at(agreement, &["SellerTradeParty"]).and_then(|s| text(s, path));
    let tax = |scheme: &str| {
        let numbers = all(
            agreement,
            &["SellerTradeParty", "SpecifiedTaxRegistration", "ID"],
        );
        let number = numbers
            .into_iter()
            .find(|id| id.attribute("schemeID") == Some(scheme));
        number.and_then(text_of)
    };
    let place = |name: &str| seller(&["PostalTradeAddress", name]);
    let profile = here(&[
        "ExchangedDocumentContext",
        "GuidelineSpecifiedDocumentContextParameter",
        "ID",
    ]);
    let (discount, unclear_discount) = cii_discounts(
        settlement,
        date(text(document, &["IssueDateTime", "DateTimeString"])).as_deref(),
        sum("GrandTotalAmount").as_deref(),
    );
    EInvoice {
        kind: kind(text(document, &["TypeCode"]).as_deref()),
        format: format_name(profile.as_deref(), "ZUGFeRD / Factur-X"),
        number: text(document, &["ID"]).unwrap_or_default(),
        date: date(text(document, &["IssueDateTime", "DateTimeString"])),
        discount,
        unclear_discount,
        due_date: date(text(
            settlement,
            &[
                "SpecifiedTradePaymentTerms",
                "DueDateDateTime",
                "DateTimeString",
            ],
        )),
        total: sum("GrandTotalAmount"),
        subtotal: sum("TaxBasisTotalAmount"),
        payable: sum("DuePayableAmount"),
        currency: currency(text(settlement, &["InvoiceCurrencyCode"])),
        supplier: seller(&["Name"]),
        address: address([
            place("LineOne"),
            place("LineTwo"),
            place("PostcodeCode"),
            place("CityName"),
            place("CountryID"),
        ]),
        vat_id: tax("VA"),
        tax_id: tax("FC"),
        email: seller(&[
            "DefinedTradeContact",
            "EmailURIUniversalCommunication",
            "URIID",
        ])
        .or_else(|| seller(&["URIUniversalCommunication", "URIID"]))
        .filter(|mail| mail.contains('@')),
        recipient: text(agreement, &["BuyerTradeParty", "Name"]),
        order: text(
            agreement,
            &["BuyerOrderReferencedDocument", "IssuerAssignedID"],
        ),
        payee: text(settlement, &["PayeeTradeParty", "Name"]),
        means: means(
            all(settlement, &["SpecifiedTradeSettlementPaymentMeans"]),
            "TypeCode",
        ),
        accounts: accounts(
            all(settlement, &["SpecifiedTradeSettlementPaymentMeans"]),
            &["PayeePartyCreditorFinancialAccount", "IBANID"],
            &["PayeeSpecifiedCreditorFinancialInstitution", "BICID"],
        ),
        reference: text(settlement, &["PaymentReference"]),
        credited_invoice: text(
            settlement,
            &["InvoiceReferencedDocument", "IssuerAssignedID"],
        ),
        period: {
            let day = |name: &str| {
                let path = ["BillingSpecifiedPeriod", name, "DateTimeString"];
                text(settlement, &path)
            };
            period(day("StartDateTime"), day("EndDateTime"))
        },
        items: ["IncludedSupplyChainTradeLineItem", "IncludedCIILineItem"]
            .iter()
            .flat_map(|name| all(trade, &[name]))
            .take(MAX_ITEMS)
            .map(|line| Item {
                name: text(line, &["SpecifiedTradeProduct", "Name"]).unwrap_or_default(),
                quantity: [
                    "SpecifiedLineTradeDelivery",
                    "SpecifiedSupplyChainTradeDelivery",
                ]
                .iter()
                .find_map(|name| decimal(text(line, &[name, "BilledQuantity"]))),
                amount: amount(text(
                    line,
                    &[
                        "SpecifiedLineTradeSettlement",
                        "SpecifiedTradeSettlementLineMonetarySummation",
                        "LineTotalAmount",
                    ],
                )),
            })
            .collect(),
    }
}

fn ubl(root: Node, credit_note: bool) -> EInvoice {
    let here = |path: &[&str]| text(root, path);
    let seller = |path: &[&str]| {
        at(root, &["AccountingSupplierParty", "Party"]).and_then(|party| text(party, path))
    };
    let tax = |vat: bool| {
        let schemes = all(
            root,
            &["AccountingSupplierParty", "Party", "PartyTaxScheme"],
        );
        let scheme = schemes
            .into_iter()
            .find(|scheme| (text(*scheme, &["TaxScheme", "ID"]).as_deref() == Some("VAT")) == vat);
        scheme.and_then(|scheme| text(scheme, &["CompanyID"]))
    };
    let buyer = |path: &[&str]| {
        at(root, &["AccountingCustomerParty", "Party"]).and_then(|party| text(party, path))
    };
    let sum = |name: &str| amount(here(&["LegalMonetaryTotal", name]));
    let place = |name: &str| seller(&["PostalAddress", name]);
    let code = here(&["InvoiceTypeCode"]).or_else(|| here(&["CreditNoteTypeCode"]));
    let notes = all(root, &["PaymentTerms", "Note"]);
    let (discount, unclear_discount) = discount(
        Vec::new(),
        notes.into_iter().filter_map(text_of).collect(),
        date(here(&["IssueDate"])).as_deref(),
        sum("TaxInclusiveAmount").as_deref(),
    );
    EInvoice {
        kind: if credit_note {
            Kind::CreditNote
        } else {
            kind(code.as_deref())
        },
        format: format_name(here(&["CustomizationID"]).as_deref(), "UBL"),
        number: here(&["ID"]).unwrap_or_default(),
        date: date(here(&["IssueDate"])),
        discount,
        unclear_discount,
        due_date: date(here(&["DueDate"]).or_else(|| here(&["PaymentMeans", "PaymentDueDate"]))),
        total: sum("TaxInclusiveAmount"),
        subtotal: sum("TaxExclusiveAmount"),
        payable: sum("PayableAmount"),
        currency: currency(here(&["DocumentCurrencyCode"])),
        supplier: seller(&["PartyLegalEntity", "RegistrationName"])
            .or_else(|| seller(&["PartyName", "Name"])),
        address: address([
            place("StreetName"),
            place("AdditionalStreetName"),
            place("PostalZone"),
            place("CityName"),
            seller(&["PostalAddress", "Country", "IdentificationCode"]),
        ]),
        vat_id: tax(true),
        tax_id: tax(false),
        email: seller(&["Contact", "ElectronicMail"]).filter(|mail| mail.contains('@')),
        recipient: buyer(&["PartyLegalEntity", "RegistrationName"])
            .or_else(|| buyer(&["PartyName", "Name"])),
        order: here(&["OrderReference", "ID"]),
        payee: here(&["PayeeParty", "PartyName", "Name"])
            .or_else(|| here(&["PayeeParty", "PartyLegalEntity", "RegistrationName"])),
        means: means(all(root, &["PaymentMeans"]), "PaymentMeansCode"),
        accounts: accounts(
            all(root, &["PaymentMeans"]),
            &["PayeeFinancialAccount", "ID"],
            &["PayeeFinancialAccount", "FinancialInstitutionBranch", "ID"],
        ),
        reference: here(&["PaymentMeans", "PaymentID"]),
        credited_invoice: here(&["BillingReference", "InvoiceDocumentReference", "ID"]),
        period: period(
            here(&["InvoicePeriod", "StartDate"]),
            here(&["InvoicePeriod", "EndDate"]),
        ),
        items: ["InvoiceLine", "CreditNoteLine"]
            .iter()
            .flat_map(|name| all(root, &[name]))
            .take(MAX_ITEMS)
            .map(|line| Item {
                name: text(line, &["Item", "Name"]).unwrap_or_default(),
                quantity: decimal(
                    text(line, &["InvoicedQuantity"]).or_else(|| text(line, &["CreditedQuantity"])),
                ),
                amount: amount(text(line, &["LineExtensionAmount"])),
            })
            .collect(),
    }
}

/// What may be before a character of a number or an amount.
#[derive(Clone, Copy, PartialEq)]
enum Gap {
    None,
    /// "INV-77" is also "INV 77" and "INV77".
    Separators,
    Thousands,
    DecimalPoint,
}

impl Gap {
    /// Where the next character is.
    fn skip(self, text: &[char], at: usize) -> Option<usize> {
        let space = |at: usize| usize::from(text.get(at).copied().is_some_and(space_in_line));
        match self {
            Self::None => Some(at),
            Self::Separators => {
                let rest = text[at..].iter().take(4);
                let count = rest.take_while(|c| !c.is_alphanumeric()).count();
                (count < 4).then_some(at + count)
            }
            Self::Thousands => {
                let mark = text.get(at).is_some_and(|c| ".,'’".contains(*c));
                Some(at + usize::from(mark).max(space(at)))
            }
            Self::DecimalPoint => {
                let at = at + space(at);
                let point = text.get(at).is_some_and(|c| ".,".contains(*c));
                point.then(|| at + 1 + space(at + 1))
            }
        }
    }
}

/// Every place where the text has these characters, as start and end.
fn places<'a>(
    text: &'a [char],
    wanted: &'a [(Gap, char)],
) -> impl Iterator<Item = (usize, usize)> + 'a {
    (0..text.len()).filter_map(move |start| {
        let end = wanted.iter().try_fold(start, |at, (gap, c)| {
            let at = gap.skip(text, at)?;
            (text.get(at) == Some(c)).then_some(at + 1)
        });
        Some((start, end.filter(|_| !wanted.is_empty())?))
    })
}

fn space_in_line(c: char) -> bool {
    c.is_whitespace() && !c.is_control()
}

fn letters(text: &str) -> Vec<char> {
    text.chars().flat_map(char::to_lowercase).collect()
}

/// Whether a text has this invoice number, and not only as a part of another one.
fn has_number(text: &[char], number: &str) -> bool {
    let mut wanted: Vec<(Gap, char)> = Vec::new();
    let mut gap = Gap::None;
    for c in letters(number) {
        if !c.is_alphanumeric() {
            gap = Gap::Separators;
            continue;
        }
        let known = wanted.last();
        if known.is_some_and(|(_, last)| last.is_ascii_digit() != c.is_ascii_digit()) {
            gap = Gap::Separators;
        }
        let first = wanted.is_empty();
        wanted.push((if first { Gap::None } else { gap }, c));
        gap = Gap::None;
    }
    // "2026-12" is not in "2026-12-05", and "INV-77" is not in "INV-77A".
    let goes_on = |next: Option<&char>, after: Option<&char>| {
        next.is_some_and(|c| {
            c.is_alphanumeric()
                || "-/.".contains(*c) && after.is_some_and(|after| after.is_ascii_digit())
        })
    };
    let found = places(text, &wanted).any(|(start, end)| {
        let before = |back: usize| start.checked_sub(back).map(|at| &text[at]);
        !goes_on(before(1), before(2)) && !goes_on(text.get(end), text.get(end + 1))
    });
    found
}

/// Whether a text has the amount, in any usual way to write it.
fn has_amount(text: &[char], amount: &str) -> bool {
    let amount = amount.trim_start_matches('-');
    let (whole, part) = amount.split_once('.').unwrap_or((amount, "00"));
    let size = whole.len();
    let whole = whole.chars().enumerate().map(|(index, c)| {
        let group = index > 0 && (size - index) % 3 == 0;
        (if group { Gap::Thousands } else { Gap::None }, c)
    });
    let part = part.chars().enumerate().map(|(index, c)| {
        let first = index == 0;
        (if first { Gap::DecimalPoint } else { Gap::None }, c)
    });
    let wanted: Vec<_> = whole.chain(part).collect();
    let digit = |c: Option<&char>| c.is_some_and(|c| c.is_ascii_digit());
    let mark = |c: Option<&char>| c.is_some_and(|c| ".,'’".contains(*c));
    let found = places(text, &wanted).any(|(start, end)| {
        let before = |back: usize| start.checked_sub(back).map(|at| &text[at]);
        // "1 234,50" is not 234.50, but the 77 of "INV-77 234,50" is not a part of the amount.
        let thousands = || {
            let mut back = 2;
            while digit(before(back)) {
                back += 1;
            }
            let joined = before(back).is_some_and(|c| "-/_".contains(*c))
                && before(back + 1).is_some_and(|c| c.is_alphanumeric());
            size % 3 == 0 && before(1).copied().is_some_and(space_in_line) && back > 2 && !joined
        };
        let larger = digit(before(1)) || mark(before(1)) && digit(before(2)) || thousands();
        let longer = digit(text.get(end)) || mark(text.get(end)) && digit(text.get(end + 1));
        !larger && !longer
    });
    found
}

impl EInvoice {
    /// Whether the printed text shows the number and the total. Data without a total never does.
    /// `None` without readable text.
    pub fn matches(&self, printed: &str) -> Option<bool> {
        if !printed.contains(char::is_alphanumeric) {
            return None;
        }
        let total = self.total.as_deref().or(self.payable.as_deref());
        let printed = letters(printed);
        let total = total.is_some_and(|total| has_amount(&printed, total));
        Some(total && has_number(&printed, &self.number))
    }

    /// The fields that an invoice has in the Inbox.
    pub fn suggestions(&self) -> crate::payment::invoice::Suggestions {
        [
            ("vendor", &self.supplier),
            ("invoice_id", &Some(self.number.clone())),
            ("date", &self.date),
            ("amount", &self.total),
            ("currency", &self.currency),
            ("vendor_address", &self.address),
            ("vendor_vat_id", &self.vat_id),
            ("vendor_tax_id", &self.tax_id),
            ("vendor_email", &self.email),
        ]
        .into_iter()
        .filter_map(|(field, value)| Some((field.into(), self.suggestion(value.as_deref()?))))
        .collect()
    }

    /// How the invoice gets paid. An amount of zero that is left to pay counts before the codes.
    pub fn payment_method(&self) -> crate::payment::invoice::PaymentData {
        use crate::invoice_details::PaymentMethod;
        use crate::payment::invoice::PaymentData;
        let number = |amount: &Option<String>| amount.as_ref()?.parse::<f64>().ok();
        let settled = number(&self.payable) == Some(0.0);
        if settled && number(&self.total).is_some_and(|total| total != 0.0) {
            return PaymentData::Says(self.suggestion(PaymentMethod::Paid.key()));
        }
        let mut methods = self.means.iter().map(|code| match code.as_str() {
            "49" | "59" => Some(PaymentMethod::DirectDebit),
            "30" | "31" | "42" | "58" => Some(PaymentMethod::Transfer),
            _ => None,
        });
        match methods.next() {
            None => PaymentData::Nothing,
            Some(Some(first)) if methods.all(|other| other == Some(first)) => {
                PaymentData::Says(self.suggestion(first.key()))
            }
            // These codes only say that nothing is defined.
            Some(_) if self.means.iter().all(|code| code == "1" || code == "ZZZ") => {
                PaymentData::Unclear
            }
            Some(_) => PaymentData::Several,
        }
    }

    fn suggestion(&self, value: &str) -> crate::payment::invoice::Suggestion {
        crate::payment::invoice::Suggestion {
            remembered: false,
            ocr: false,
            e_invoice: true,
            value: value.to_owned(),
            evidence: self.evidence(),
        }
    }

    fn evidence(&self) -> crate::payment::Evidence {
        crate::payment::Evidence {
            page: 1,
            quote: format!("Invoice data ({})", self.format),
            region: None,
        }
    }

    /// Puts the data before what was recognised on the pages.
    pub fn complete(&self, found: &mut crate::payment::invoice::DetailedSuggestions) {
        use crate::invoice_details::{AccountField, Field, Fields};
        let (start, end) = self.period.clone().unzip();
        let (discount, until) = self.discount.clone().unzip();
        if discount.is_some() || self.unclear_discount {
            found.unclear_discount = self.unclear_discount;
            // The page can leave out what makes it unclear.
            for field in [Field::Discount, Field::DiscountDate] {
                found.details.fields.remove(&field);
            }
        }
        for (field, value) in [
            (Field::ServiceStart, &start),
            (Field::ServiceEnd, &end),
            (Field::Total, &self.total),
            (Field::Subtotal, &self.subtotal),
            (Field::OutstandingBalance, &self.payable),
            (Field::DueDate, &self.due_date),
            (Field::Discount, &discount),
            (Field::DiscountDate, &until),
            (Field::PoNumber, &self.order),
            (Field::RecipientName, &self.recipient),
            (Field::CreditedInvoice, &self.credited_invoice),
        ] {
            if let Some(value) = value {
                found
                    .details
                    .fields
                    .insert(field, Some(self.suggestion(value)));
            }
        }
        let payee = self.payee.as_ref().or(self.supplier.as_ref()).cloned();
        let mut accounts: Vec<Fields<AccountField, _>> = self
            .accounts
            .iter()
            .map(|account| {
                [
                    (AccountField::Payee, &payee),
                    (AccountField::Iban, &Some(account.iban.clone())),
                    (AccountField::Bic, &account.bic),
                    (AccountField::Reference, &self.reference),
                ]
                .into_iter()
                .filter_map(|(field, value)| {
                    Some((field, Some(self.suggestion(value.as_deref()?))))
                })
                .collect()
            })
            .collect();
        if !accounts.is_empty() {
            // Another account on the page stays, so a person can see the difference.
            let printed = found.details.accounts.take().unwrap_or_default();
            accounts.extend(printed.into_iter().filter(|row| {
                let iban = row.get(&AccountField::Iban).and_then(|iban| iban.as_ref());
                let iban = iban.and_then(|iban| crate::payment::normalize("iban", &iban.value));
                iban.is_some_and(|iban| self.accounts.iter().all(|known| known.iban != iban))
            }));
            found.details.accounts = Some(accounts);
        }
        if self.kind == Kind::CreditNote {
            found.credit_note = Some(self.evidence());
        }
    }
}

/// The invoice data of ZUGFeRD, Factur-X and similar PDFs. A PDF keeps an attached file as an
/// object of its own, so this looks for those objects and does not trust any other structure or
/// name in the file. Encrypted PDFs, which these formats forbid, give nothing.
pub fn in_pdf(pdf: &[u8]) -> Option<Reading> {
    use std::io::Read;
    static STREAM: std::sync::LazyLock<regex::bytes::Regex> = std::sync::LazyLock::new(|| {
        regex::bytes::Regex::new(r"(?-u)>>\s*stream\r?\n").expect("start of a stream")
    });
    const MAX_FILES: usize = 1000;
    const MAX_READ: usize = 5;
    let has = |text: &[u8], word: &[u8]| text.windows(word.len()).any(|part| part == word);
    let mut found = None;
    let (mut files, mut read_files) = (0, 0);
    for start in STREAM.find_iter(pdf) {
        let before = &pdf[start.start().saturating_sub(2048)..start.start()];
        let object = before.windows(4).rposition(|word| word == b" obj");
        let head = &before[object.unwrap_or(0)..];
        if !has(head, b"EmbeddedFile") && !has(head, b"xml") || has(head, b"Metadata") {
            continue;
        }
        files += 1;
        if files > MAX_FILES {
            break;
        }
        let body = &pdf[start.end()..];
        let read = |limit: usize| {
            let mut bytes = Vec::new();
            if has(head, b"FlateDecode") {
                // What came out before an error still tells what the file is.
                let _ = flate2::read::ZlibDecoder::new(body)
                    .take(limit as u64)
                    .read_to_end(&mut bytes);
            } else {
                let body = &body[..body.len().min(limit)];
                let end = body.windows(9).position(|word| word == b"endstream");
                bytes.extend_from_slice(&body[..end.unwrap_or(body.len())]);
            }
            bytes
        };
        if !claims(&read(HEAD)) {
            continue;
        }
        read_files += 1;
        if read_files > MAX_READ {
            break;
        }
        // A changed PDF has the newest file last.
        let reading = Reading::of(&read(MAX_BYTES + 1));
        if reading.data().is_some() || found.is_none() {
            found = Some(reading);
        }
    }
    found
}

/// The data in a PDF, or else in the XML file that came with it.
pub fn of_document(pdf: &[u8], xml: Option<&[u8]>) -> Option<Reading> {
    let inside = in_pdf(pdf);
    match xml {
        Some(xml) if inside.as_ref().is_none_or(|read| read.data().is_none()) => {
            Some(Reading::of(xml))
        }
        _ => inside,
    }
}

pub fn is_xml_name(name: &str) -> bool {
    name.to_lowercase().ends_with(".xml")
}

/// The PDF of each XML file, by position, when both are the same invoice. `alone` says that the
/// files came together, so one PDF and one XML belong together whatever their names are.
fn pair(
    pdfs: &[(&str, Option<Reading>)],
    xmls: &[(&str, &Reading)],
    alone: bool,
) -> Vec<Option<usize>> {
    let stem = |name: &str| {
        let name = name.to_lowercase();
        name.rsplit_once('.')
            .map_or(name.clone(), |(stem, _)| stem.to_owned())
    };
    let mut taken = vec![false; pdfs.len()];
    let mut found = vec![None; xmls.len()];
    static DATE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(^|[^0-9])20[0-9]{2}(?:-[0-9]{2}-|[0-9]{2})[0-9]{2}([^0-9]|$)")
            .expect("date in a file name")
    });
    let number = |read: &Reading| read.data().map(|data| data.number.clone());
    type Pdf<'a> = (&'a str, Option<Reading>);
    type File<'a> = (&'a str, &'a Reading);
    let by_data = |(_, inside): &Pdf, (_, read): &File| {
        let inside = inside.as_ref().and_then(number);
        inside.is_some() && inside == number(read)
    };
    let by_stem = |(pdf, _): &Pdf, (xml, _): &File| stem(pdf) == stem(xml);
    let by_number = |(name, _): &Pdf, (_, read): &File| {
        // Nobody sends more, and comparing every name would take long.
        let few = pdfs.len() <= 100;
        let Some(number) = number(read).filter(|number| few && number.len() >= 4) else {
            return false;
        };
        // The longest file names that systems allow. An email can claim any length.
        let name: String = name.chars().take(255).collect();
        // "2026-12-05-RE-1001.pdf" names invoice RE-1001.
        let undated = DATE.replace_all(&name, "$1 $2");
        has_number(&letters(&name), &number) || has_number(&letters(&undated), &number)
    };
    let only = |(pdf, _): &Pdf, _: &File| {
        alone && pdfs.len() == 1 && xmls.len() == 1 && !crate::mail_check::names_other_document(pdf)
    };
    // The data inside a PDF can show that it is another invoice.
    let differ = |(_, inside): &Pdf, (_, read): &File| {
        let inside = inside.as_ref().and_then(number);
        inside.is_some_and(|inside| number(read).is_some_and(|number| number != inside))
    };
    type Rule<'a> = &'a dyn Fn(&Pdf, &File) -> bool;
    for rule in [&by_data as Rule, &by_stem, &by_number, &only] {
        for (index, xml) in xmls.iter().enumerate() {
            if found[index].is_some() {
                continue;
            }
            let mut fits = (0..pdfs.len())
                .filter(|&pdf| !taken[pdf] && rule(&pdfs[pdf], xml) && !differ(&pdfs[pdf], xml));
            if let (Some(pdf), None) = (fits.next(), fits.next()) {
                taken[pdf] = true;
                found[index] = Some(pdf);
            }
        }
    }
    found
}

/// A file to store as one document.
pub struct Intake {
    pub name: String,
    pub pdf: Vec<u8>,
    /// The e-invoice that came beside the PDF.
    pub xml: Option<Vec<u8>>,
}

/// Turns the files that came together into documents. XML files that are no e-invoices are left
/// out, and e-invoices that can't be read are returned as problems.
pub fn intake(files: Vec<(String, Vec<u8>)>, alone: bool) -> (Vec<Intake>, Vec<(String, String)>) {
    const MAX_FILES: usize = 100;
    let (mut documents, mut xmls, mut problems) = (Vec::new(), Vec::new(), Vec::new());
    for (name, bytes) in files {
        if bytes.starts_with(b"%PDF") {
            documents.push(Intake {
                name,
                pdf: bytes,
                xml: None,
            });
        } else if xmls.len() >= MAX_FILES {
            if claims(&bytes) {
                let problem = format!("There are more than {MAX_FILES} e-invoices");
                problems.push((name, problem));
            }
        } else {
            let read = Reading::of(&bytes);
            if read.data().is_some() || claims(&bytes) {
                xmls.push((name, bytes, read));
            }
        }
    }
    // Most uploads and emails have no XML file, and then nothing has to be compared.
    let pdfs: Vec<_> = documents
        .iter()
        .filter(|_| !xmls.is_empty())
        .map(|doc| (doc.name.as_str(), in_pdf(&doc.pdf)))
        .collect();
    let named: Vec<_> = xmls
        .iter()
        .map(|(name, _, read)| (name.as_str(), read))
        .collect();
    let pairs = pair(&pdfs, &named, alone);
    for ((name, bytes, read), pdf) in xmls.into_iter().zip(pairs) {
        if let Some(pdf) = pdf {
            documents[pdf].xml = Some(bytes);
            continue;
        }
        let page = match read {
            Reading::Data(data) => preview(&data, &bytes).map_err(|error| format!("{error:#}")),
            Reading::Error(error) => Err(error),
        };
        match page {
            Ok(pdf) => documents.push(Intake {
                name,
                pdf,
                xml: None,
            }),
            Err(error) => problems.push((name, error)),
        }
    }
    (documents, problems)
}

mod preview;
use preview::render as preview;

#[cfg(test)]
mod tests;
