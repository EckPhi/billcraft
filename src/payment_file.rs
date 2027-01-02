//! A SEPA credit transfer (pain.001) for several invoices. BillCraft only writes the file. A person
//! uploads it to their bank and approves it there.
use crate::payment::code::{self, Transfer};
use crate::payment::normalize;
use chrono::{DateTime, Datelike, Days, NaiveDate, NaiveDateTime, Utc, Weekday};
use serde::{Deserialize, Serialize};

pub const MAX_PAYMENTS: usize = 500;
const MAX_ACCOUNTS: usize = 20;
/// Banks refuse an order for a day that is further away.
pub const MAX_DAYS_AHEAD: u64 = 90;

/// The version of the message. Banks differ in what they still accept.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Version {
    /// From 2019.
    #[default]
    #[serde(rename = "pain.001.001.09")]
    V09,
    /// From 2009.
    #[serde(rename = "pain.001.001.03")]
    V03,
}

impl Version {
    fn name(self) -> &'static str {
        match self {
            Self::V09 => "pain.001.001.09",
            Self::V03 => "pain.001.001.03",
        }
    }
}

/// An account of the organization that pays.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Account {
    pub iban: String,
    pub holder: String,
    #[serde(default)]
    pub version: Version,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Payment {
    pub document: String,
    /// As they were when the file was made, because the invoice can change or go.
    pub vendor: String,
    pub number: String,
    /// The texts are as in the file.
    pub transfer: Transfer,
    /// Less than asked for, because of the cash discount.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub discount: bool,
}

/// A file that was made. It keeps its payments, so that it can be downloaded again without a change.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PaymentFile {
    /// Also the ID of the message, by which a bank can recognize the same file.
    pub id: String,
    pub org_id: String,
    pub created_at: DateTime<Utc>,
    /// In the time zone of the organization.
    pub written_at: NaiveDateTime,
    #[serde(default)]
    pub created_by: String,
    pub account: Account,
    pub execute_on: NaiveDate,
    pub payments: Vec<Payment>,
    /// A person said that it was not uploaded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taken_back_at: Option<DateTime<Utc>>,
}

/// Checks the accounts that a person entered.
pub fn accounts(accounts: Vec<Account>) -> Result<Vec<Account>, String> {
    if accounts.len() > MAX_ACCOUNTS {
        return Err("Too many bank accounts".into());
    }
    let mut checked: Vec<Account> = Vec::new();
    for account in accounts {
        let Some(iban) = normalize("iban", &account.iban) else {
            return Err(format!("{} is not a valid IBAN", account.iban.trim()));
        };
        if !code::in_sepa(&iban) {
            return Err(format!("{iban} is outside SEPA"));
        }
        let holder = account
            .holder
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if !(1..=70).contains(&holder.chars().count()) || plain(&holder).is_none() {
            return Err("Enter the name of the account holder with up to 70 letters".into());
        }
        if checked.iter().any(|known| known.iban == iban) {
            return Err(format!("{iban} is there twice"));
        }
        checked.push(Account {
            iban,
            holder,
            version: account.version,
        });
    }
    Ok(checked)
}

/// The characters that every bank takes. Letters with a mark lose it. None if a letter has no Latin
/// equivalent, because a name must not lose a part.
pub fn plain(text: &str) -> Option<String> {
    let mut out = String::new();
    for c in text.chars() {
        let replaced = match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' => {
                out.push(c);
                continue;
            }
            '/' | '-' | '?' | ':' | '(' | ')' | '.' | ',' | '\'' | '+' => {
                out.push(c);
                continue;
            }
            'ä' | 'æ' => "ae",
            'ö' | 'œ' => "oe",
            'ü' => "ue",
            'Ä' | 'Æ' => "Ae",
            'Ö' | 'Œ' => "Oe",
            'Ü' => "Ue",
            'ß' => "ss",
            'ẞ' => "SS",
            '&' => "+",
            '–' | '—' | '_' | '‐' | '‑' => "-",
            '’' | '‘' | '`' | '´' | '"' | '“' | '”' | '„' | '«' | '»' => "'",
            'à' | 'á' | 'â' | 'ã' | 'å' | 'ā' | 'ă' | 'ą' => "a",
            'À' | 'Á' | 'Â' | 'Ã' | 'Å' | 'Ā' | 'Ă' | 'Ą' => "A",
            'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => "c",
            'Ç' | 'Ć' | 'Ĉ' | 'Ċ' | 'Č' => "C",
            'ď' | 'đ' | 'ð' => "d",
            'Ď' | 'Đ' | 'Ð' => "D",
            'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ė' | 'ę' | 'ě' => "e",
            'È' | 'É' | 'Ê' | 'Ë' | 'Ē' | 'Ė' | 'Ę' | 'Ě' => "E",
            'ĝ' | 'ğ' | 'ġ' | 'ģ' => "g",
            'Ĝ' | 'Ğ' | 'Ġ' | 'Ģ' => "G",
            'ĥ' | 'ħ' => "h",
            'Ĥ' | 'Ħ' => "H",
            'ì' | 'í' | 'î' | 'ï' | 'ī' | 'į' | 'ı' => "i",
            'Ì' | 'Í' | 'Î' | 'Ï' | 'Ī' | 'Į' | 'İ' => "I",
            'ĵ' => "j",
            'Ĵ' => "J",
            'ķ' => "k",
            'Ķ' => "K",
            'ĺ' | 'ļ' | 'ľ' | 'ł' => "l",
            'Ĺ' | 'Ļ' | 'Ľ' | 'Ł' => "L",
            'ñ' | 'ń' | 'ņ' | 'ň' => "n",
            'Ñ' | 'Ń' | 'Ņ' | 'Ň' => "N",
            'ò' | 'ó' | 'ô' | 'õ' | 'ø' | 'ō' | 'ő' => "o",
            'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ø' | 'Ō' | 'Ő' => "O",
            'ŕ' | 'ř' => "r",
            'Ŕ' | 'Ř' => "R",
            'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => "s",
            'Ś' | 'Ŝ' | 'Ş' | 'Š' | 'Ș' => "S",
            'ţ' | 'ť' | 'ț' => "t",
            'Ţ' | 'Ť' | 'Ț' => "T",
            'ù' | 'ú' | 'û' | 'ū' | 'ů' | 'ű' | 'ų' => "u",
            'Ù' | 'Ú' | 'Û' | 'Ū' | 'Ů' | 'Ű' | 'Ų' => "U",
            'ŵ' => "w",
            'Ŵ' => "W",
            'ý' | 'ÿ' => "y",
            'Ý' | 'Ÿ' => "Y",
            'ź' | 'ż' | 'ž' => "z",
            'Ź' | 'Ż' | 'Ž' => "Z",
            c if c.is_alphanumeric() => return None,
            // Decomposed text has the mark behind its letter.
            '\u{308}' if out.ends_with(['a', 'o', 'u', 'A', 'O', 'U']) => "e",
            '\u{300}'..='\u{36f}' => continue,
            _ => " ",
        };
        out.push_str(replaced);
    }
    let text = out.split_whitespace().collect::<Vec<_>>().join(" ");
    (!text.is_empty()).then_some(text)
}

/// The transfer with the texts that the file can have. Without a reference, the payee gets the invoice
/// number.
pub fn prepare(mut transfer: Transfer, number: &str) -> Result<Transfer, String> {
    let unsuitable = |name: &str| format!("The {name} has characters that a file cannot have.");
    transfer.payee = plain(&transfer.payee).ok_or_else(|| unsuitable("payee"))?;
    if transfer.payee.len() > 70 {
        return Err("The payee is longer than 70 characters.".into());
    }
    // One wrong BIC would make the whole file invalid.
    let bic = |bic: &String| {
        let code = bic.as_bytes();
        !matches!(code.get(6), Some(b'0' | b'1')) && code.get(7) != Some(&b'O')
    };
    if !transfer.bic.as_ref().is_none_or(bic) {
        return Err("The BIC is not valid.".into());
    }
    if let Some(reference) = transfer.reference.take() {
        // A changed reference would be another one.
        let same = plain(&reference).filter(|text| *text == reference);
        let reference = same.ok_or_else(|| unsuitable("reference"))?;
        if reference.starts_with('/') || reference.ends_with('/') || reference.contains("//") {
            return Err("A reference in a file cannot start or end with a slash, or have two in a row. Save it as the remittance text.".into());
        }
        transfer.reference = Some(reference);
        return Ok(transfer);
    }
    let text = match transfer.remittance.take() {
        Some(text) => Some(plain(&text).ok_or_else(|| unsuitable("remittance text"))?),
        None => plain(number),
    };
    if text.as_ref().is_some_and(|text| text.len() > 140) {
        return Err("The remittance text is longer than 140 characters.".into());
    }
    transfer.remittance = text;
    Ok(transfer)
}

/// Whether banks settle SEPA transfers on the day (the closing days of T2).
fn banking_day(day: NaiveDate) -> bool {
    let fixed = [(1, 1), (5, 1), (12, 25), (12, 26)];
    let easter = easter(day.year());
    !matches!(day.weekday(), Weekday::Sat | Weekday::Sun)
        && !fixed.contains(&(day.month(), day.day()))
        && easter - Days::new(2) != day
        && easter + Days::new(1) != day
}

/// The same day, or the first one after it on which banks work.
pub fn next_banking_day(mut day: NaiveDate) -> NaiveDate {
    while !banking_day(day) {
        day = day + Days::new(1);
    }
    day
}

/// Easter Sunday in the Gregorian calendar.
fn easter(year: i32) -> NaiveDate {
    let (a, b, c) = (year % 19, year / 100, year % 100);
    let g = (8 * b + 13) / 25;
    let h = (19 * a + b - b / 4 - g + 15) % 30;
    let l = (32 + 2 * (b % 4) + 2 * (c / 4) - h - c % 4) % 7;
    let m = (a + 11 * h + 22 * l) / 451;
    let n = h + l - 7 * m + 114;
    NaiveDate::from_ymd_opt(year, (n / 31) as u32, (n % 31 + 1) as u32).expect("date of Easter")
}

pub fn check_day(day: NaiveDate, today: NaiveDate) -> Result<(), String> {
    if day < today {
        return Err("The execution date is in the past".into());
    }
    if day > today + Days::new(MAX_DAYS_AHEAD) {
        return Err(format!(
            "The execution date is more than {MAX_DAYS_AHEAD} days away"
        ));
    }
    if !banking_day(day) {
        let next = next_banking_day(day);
        return Err(format!(
            "Banks do not transfer on {day}. The next possible day is {next}"
        ));
    }
    Ok(())
}

/// An amount with two decimals in cents.
pub fn cents(amount: &str) -> Option<u64> {
    let amount = code::cents(amount)?;
    let (whole, fraction) = amount.split_once('.')?;
    let whole: u64 = whole.parse().ok()?;
    whole.checked_mul(100)?.checked_add(fraction.parse().ok()?)
}

pub fn amount(cents: u64) -> String {
    format!("{}.{:02}", cents / 100, cents % 100)
}

/// Letters and digits only, as the same number can be written in several ways.
fn number_key(number: &str) -> String {
    let letters = number.chars().filter(|c| c.is_alphanumeric());
    letters.flat_map(char::to_lowercase).collect()
}

/// Whether the two pay the same invoice, also if it is in BillCraft twice.
pub fn same(a: &Payment, b: &Payment) -> bool {
    let number = number_key(&a.number);
    a.document == b.document
        || !number.is_empty()
            && number == number_key(&b.number)
            && a.transfer.iban == b.transfer.iban
}

/// A text between tags. `plain` leaves none of these characters, but the account holder and a reference
/// come from people.
fn escaped(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

impl PaymentFile {
    pub fn total(&self) -> u64 {
        let amounts = self.payments.iter();
        amounts
            .filter_map(|payment| cents(&payment.transfer.amount))
            .sum()
    }

    /// Whether its payments can be on their way.
    pub fn counts(&self) -> bool {
        self.taken_back_at.is_none()
    }

    pub fn file_name(&self) -> String {
        let id = self.id.get(..8).unwrap_or(&self.id);
        format!("sepa-{}-{id}.xml", self.written_at.format("%Y-%m-%d"))
    }

    pub fn xml(&self) -> String {
        let version = self.account.version;
        let count = self.payments.len();
        let total = amount(self.total());
        let id = escaped(&self.id);
        let holder = plain(&self.account.holder).unwrap_or_default();
        let holder: String = escaped(&holder.chars().take(70).collect::<String>());
        let day = match version {
            Version::V09 => format!("<Dt>{}</Dt>", self.execute_on),
            Version::V03 => self.execute_on.to_string(),
        };
        let mut xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<Document xmlns="urn:iso:std:iso:20022:tech:xsd:{name}">
  <CstmrCdtTrfInitn>
    <GrpHdr>
      <MsgId>{id}</MsgId>
      <CreDtTm>{written}</CreDtTm>
      <NbOfTxs>{count}</NbOfTxs>
      <CtrlSum>{total}</CtrlSum>
      <InitgPty><Nm>{holder}</Nm></InitgPty>
    </GrpHdr>
    <PmtInf>
      <PmtInfId>{id}</PmtInfId>
      <PmtMtd>TRF</PmtMtd>
      <BtchBookg>false</BtchBookg>
      <NbOfTxs>{count}</NbOfTxs>
      <CtrlSum>{total}</CtrlSum>
      <PmtTpInf><SvcLvl><Cd>SEPA</Cd></SvcLvl></PmtTpInf>
      <ReqdExctnDt>{day}</ReqdExctnDt>
      <Dbtr><Nm>{holder}</Nm></Dbtr>
      <DbtrAcct><Id><IBAN>{iban}</IBAN></Id></DbtrAcct>
      <DbtrAgt><FinInstnId><Othr><Id>NOTPROVIDED</Id></Othr></FinInstnId></DbtrAgt>
      <ChrgBr>SLEV</ChrgBr>
"#,
            name = version.name(),
            written = self.written_at.format("%Y-%m-%dT%H:%M:%S"),
            iban = self.account.iban,
        );
        for (index, payment) in self.payments.iter().enumerate() {
            let transfer = &payment.transfer;
            // At most 35 characters. It returns in the account statement.
            let end_to_end = format!("{}-{}", id.get(..24).unwrap_or(&id), index + 1);
            let tag = match version {
                Version::V09 => "BICFI",
                Version::V03 => "BIC",
            };
            let bank = transfer.bic.as_ref().map_or(String::new(), |bic| {
                format!(
                    "        <CdtrAgt><FinInstnId><{tag}>{bic}</{tag}></FinInstnId></CdtrAgt>\n"
                )
            });
            let about = match (&transfer.reference, &transfer.remittance) {
                // Banks in Austria also use the structured reference without `RF`.
                (Some(reference), _)
                    if transfer.iban.starts_with("AT") || reference.starts_with("RF") =>
                {
                    format!("<Strd><CdtrRefInf><Tp><CdOrPrtry><Cd>SCOR</Cd></CdOrPrtry></Tp><Ref>{}</Ref></CdtrRefInf></Strd>", escaped(reference))
                }
                (Some(text), _) | (None, Some(text)) => format!("<Ustrd>{}</Ustrd>", escaped(text)),
                (None, None) => String::new(),
            };
            let about = match &*about {
                "" => String::new(),
                about => format!("        <RmtInf>{about}</RmtInf>\n"),
            };
            xml.push_str(&format!(
                r#"      <CdtTrfTxInf>
        <PmtId><EndToEndId>{end_to_end}</EndToEndId></PmtId>
        <Amt><InstdAmt Ccy="EUR">{}</InstdAmt></Amt>
{bank}        <Cdtr><Nm>{}</Nm></Cdtr>
        <CdtrAcct><Id><IBAN>{}</IBAN></Id></CdtrAcct>
{about}      </CdtTrfTxInf>
"#,
                transfer.amount,
                escaped(&transfer.payee),
                transfer.iban,
            ));
        }
        xml.push_str("    </PmtInf>\n  </CstmrCdtTrfInitn>\n</Document>\n");
        xml
    }
}

#[cfg(test)]
mod tests;
