//! Compares a vendor with its ERP record, and says for each detail what has to happen. Nothing here
//! reads or changes anything.
use super::address;
use crate::financial::contract::{PostalAddress, VendorValues};
use crate::model::{BankAccount, Vendor};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    Name,
    PostalAddress,
    VatId,
    TaxId,
    ContactEmail,
    Website,
    /// IBAN and BIC, because one without the other can be another account.
    Bank,
    /// All other accounts. This comes after `Bank`, because it depends on that. Each is written as `IBAN BIC`, sorted and separated by a comma and a space.
    OtherBanks,
}

/// On one line, without control characters.
pub(super) fn line(text: &str) -> String {
    let words = text.split(|c: char| c.is_control() || c.is_whitespace());
    let words: Vec<_> = words.filter(|word| !word.is_empty()).collect();
    words.join(" ")
}

pub(super) fn letters(text: &str) -> String {
    let letters = text.chars().filter(|c| c.is_alphanumeric());
    letters.flat_map(char::to_uppercase).collect()
}

/// `IBAN BIC`, and empty without both. Neither contains a space.
fn bank(iban: &str, bic: &str) -> String {
    let (iban, bic) = (letters(iban), letters(bic));
    match (iban.is_empty(), bic.is_empty()) {
        (true, true) => String::new(),
        (false, true) => iban,
        _ => format!("{iban} {bic}"),
    }
}

/// The same text for the same accounts. Where the ERP page shows it, the ERP modules build it, too.
fn banks<'a>(accounts: impl Iterator<Item = (&'a str, &'a str)>) -> String {
    let mut all: Vec<_> = accounts.map(|(iban, bic)| bank(iban, bic)).collect();
    all.sort_unstable();
    all.join(", ")
}

pub(super) fn split_all(banks: &str) -> impl Iterator<Item = (&str, &str)> {
    let all = banks.split(", ").filter(|bank| !bank.is_empty());
    all.map(split)
}

pub(super) fn split(bank: &str) -> (&str, &str) {
    bank.split_once(' ').unwrap_or((bank, ""))
}

impl Field {
    pub const ALL: [Self; 8] = [
        Self::Name,
        Self::PostalAddress,
        Self::VatId,
        Self::TaxId,
        Self::ContactEmail,
        Self::Website,
        Self::Bank,
        Self::OtherBanks,
    ];

    /// Bank details never change on either side before a person there has confirmed them.
    pub fn is_bank(self) -> bool {
        matches!(self, Self::Bank | Self::OtherBanks)
    }

    /// The value in BillCraft, exactly as it is saved.
    pub fn of(self, vendor: &Vendor) -> String {
        let profile = &vendor.profile;
        match self {
            Self::Name => &vendor.name,
            Self::PostalAddress => &profile.postal_address,
            Self::VatId => &profile.vat_id,
            Self::TaxId => &profile.tax_id,
            Self::ContactEmail => &profile.contact_email,
            Self::Website => &profile.website,
            Self::Bank => return bank(&profile.iban, &profile.bic),
            Self::OtherBanks => {
                let others = profile.other_accounts.iter();
                return banks(others.map(|account| (&*account.iban, &*account.bic)));
            }
        }
        .clone()
    }

    /// The value in the ERP, or `None` if the ERP has no place for it.
    pub fn in_erp(self, values: &VendorValues) -> Option<String> {
        let text = match self {
            // A vendor without a name is a mistake, and must not delete the one in BillCraft.
            Self::Name => return values.name.as_deref().map(line).filter(|n| !n.is_empty()),
            Self::PostalAddress => return values.address.as_ref().map(address::text),
            Self::Bank => {
                let iban = values.iban.as_deref()?;
                return Some(bank(iban, values.bic.as_deref().unwrap_or_default()));
            }
            Self::OtherBanks => {
                let others = values.other_accounts.as_ref()?.iter();
                return Some(banks(others.map(|account| (&*account.iban, &*account.bic))));
            }
            Self::VatId => &values.vat_id,
            Self::TaxId => &values.tax_id,
            Self::ContactEmail => &values.email,
            Self::Website => &values.website,
        };
        text.as_deref().map(line)
    }

    /// Whether both values mean the same, however they are written.
    pub fn same(self, a: &str, b: &str) -> bool {
        match self {
            Self::Name => line(a) == line(b),
            Self::PostalAddress => address::same(a, b),
            Self::VatId | Self::TaxId => letters(a) == letters(b),
            Self::ContactEmail => a.trim().eq_ignore_ascii_case(b.trim()),
            Self::Website => {
                let plain = |text: &str| {
                    let text = text.trim().to_lowercase();
                    let text = text.split_once("://").map_or(&*text, |(_, rest)| rest);
                    let text = text.strip_prefix("www.").unwrap_or(text);
                    text.trim_end_matches('/').to_owned()
                };
                plain(a) == plain(b)
            }
            Self::Bank => {
                let ((iban, bic), (other, other_bic)) = (split(a), split(b));
                // `XXX` names the head office, like a BIC with 8 characters. An ERP often finds the
                // BIC itself, so a missing one is no difference as long as the IBAN is the same.
                let plain = |bic: &str| bic.strip_suffix("XXX").unwrap_or(bic).to_owned();
                iban == other
                    && (plain(bic) == plain(other_bic)
                        || !iban.is_empty() && (bic.is_empty() || other_bic.is_empty()))
            }
            // The BIC of another account changes nothing, because payments are matched by the IBAN.
            Self::OtherBanks => {
                let ibans = |text| {
                    split_all(text)
                        .map(|(iban, _)| iban)
                        .collect::<BTreeSet<_>>()
                };
                ibans(a) == ibans(b)
            }
        }
    }

    /// Whether the value can go to the ERP, and it is not a person who has to enter it there.
    pub fn can_send(self, value: &str) -> bool {
        match self {
            _ if value.len() > crate::financial::MAX_VENDOR_VALUE => false,
            Self::Bank | Self::OtherBanks => false,
            Self::PostalAddress => value.trim().is_empty() || address::parts(value).is_some(),
            _ => true,
        }
    }

    /// The parts of an address, if they are certain.
    pub fn address(self, value: &str) -> Option<PostalAddress> {
        (self == Self::PostalAddress).then(|| address::parts(value))?
    }

    /// Adds the value to an update for the ERP.
    pub fn send(self, value: &str, update: &mut VendorValues) {
        let text = Some(line(value));
        match self {
            Self::Name => update.name = text,
            Self::PostalAddress => {
                update.address = if value.trim().is_empty() {
                    Some(Default::default())
                } else {
                    address::parts(value)
                }
            }
            Self::VatId => update.vat_id = text,
            Self::TaxId => update.tax_id = text,
            Self::ContactEmail => update.email = text,
            Self::Website => update.website = text,
            Self::Bank | Self::OtherBanks => {}
        }
    }

    /// Takes a value from the ERP. Returns `false` if it cannot be saved here.
    pub fn take(self, value: &str, vendor: &mut Vendor) -> bool {
        let profile = &mut vendor.profile;
        let target = match self {
            Self::Name => {
                if value.is_empty() {
                    return false;
                }
                // New invoices with the previous name still belong to this vendor.
                let before = std::mem::replace(&mut vendor.name, value.to_owned());
                let mut names = std::mem::take(&mut vendor.other_names);
                names.push(before);
                vendor.set_other_names(names);
                vendor.settle_register_source();
                return true;
            }
            Self::Bank => {
                let (iban, bic) = split(value);
                let valid = crate::payment::normalize("iban", iban);
                if valid.is_none() && !iban.is_empty() {
                    return false;
                }
                profile.set_main_account(valid.unwrap_or_default(), bic.to_owned());
                return true;
            }
            Self::OtherBanks => {
                // An ERP can also have accounts without an IBAN. They stay there.
                let valid = split_all(value).filter_map(|(iban, bic)| {
                    let iban = crate::payment::normalize("iban", iban)?;
                    let bic = bic.to_owned();
                    Some(BankAccount { iban, bic })
                });
                profile.other_accounts = valid.collect();
                profile.settle_accounts();
                return true;
            }
            Self::PostalAddress => &mut profile.postal_address,
            Self::VatId => &mut profile.vat_id,
            Self::TaxId => &mut profile.tax_id,
            Self::ContactEmail => &mut profile.contact_email,
            Self::Website => &mut profile.website,
        };
        value.clone_into(target);
        vendor.settle_register_source();
        true
    }
}

/// What each side had when they were last the same. Each side writes a value in its own way, so both
/// are kept. `None` means that a person wants the value of this side to go to the other one.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Common {
    pub billcraft: Option<String>,
    pub erp: Option<String>,
}

pub type Base = BTreeMap<Field, Common>;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    Same,
    ToErp,
    FromErp,
    /// Both sides changed it, or nobody knows which one is right.
    Conflict,
}

pub fn step(field: Field, common: Option<&Common>, billcraft: &str, erp: &str) -> Step {
    if field.same(billcraft, erp) {
        return Step::Same;
    }
    let Some(common) = common else {
        return match (billcraft.trim().is_empty(), erp.trim().is_empty()) {
            (_, true) => Step::ToErp,
            (true, false) => Step::FromErp,
            (false, false) => Step::Conflict,
        };
    };
    match (
        common.billcraft.as_deref() != Some(billcraft),
        common.erp.as_deref() != Some(erp),
    ) {
        (true, false) => Step::ToErp,
        (false, true) => Step::FromErp,
        (true, true) => Step::Conflict,
        // An ERP can save a value in another way than it was sent.
        (false, false) => Step::Same,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_side_that_changed_wins() {
        let common = Common {
            billcraft: Some("A".into()),
            erp: Some("a.".into()),
        };
        let step = |billcraft, erp| step(Field::Name, Some(&common), billcraft, erp);
        assert_eq!(step("A", "a."), Step::Same, "written differently");
        assert_eq!(step("B", "a."), Step::ToErp);
        assert_eq!(step("", "a."), Step::ToErp, "deleted");
        assert_eq!(step("A", "B"), Step::FromErp);
        assert_eq!(step("A", ""), Step::FromErp);
        assert_eq!(step("B", "C"), Step::Conflict);
        assert_eq!(step("B", "B"), Step::Same, "the same change on both sides");
    }

    #[test]
    fn without_a_common_value_only_gaps_are_filled() {
        let step = |billcraft, erp| step(Field::VatId, None, billcraft, erp);
        assert_eq!(step("ATU12345678", "atu 12345678"), Step::Same);
        assert_eq!(step("ATU12345678", ""), Step::ToErp);
        assert_eq!(step("", "ATU12345678"), Step::FromErp);
        assert_eq!(step("ATU12345678", "ATU87654321"), Step::Conflict);
    }

    #[test]
    fn a_missing_bic_is_no_other_account() {
        let iban = "AT611904300234573201";
        let with = format!("{iban} BKAUATWW");
        assert!(Field::Bank.same(iban, &with));
        assert!(Field::Bank.same(&with, &format!("{iban} BKAUATWWXXX")));
        assert!(!Field::Bank.same(&with, &format!("{iban} GIBAATWW")));
        assert!(!Field::Bank.same("", " BKAUATWW"));
        assert!(!Field::Bank.same(iban, "DE89370400440532013000"));
        let mut vendor = Vendor::new("org", "Acme");
        assert!(!Field::Bank.take("AT00", &mut vendor));
        assert!(Field::Bank.take(&with, &mut vendor));
        assert_eq!(Field::Bank.of(&vendor), with);
    }

    #[test]
    fn other_accounts_are_compared_as_a_set() {
        const A: &str = "AT611904300234573201";
        const B: &str = "DE89370400440532013000";
        let mut vendor = Vendor::new("org", "Acme");
        assert!(Field::Bank.take(A, &mut vendor));
        assert!(Field::OtherBanks.take(&format!("{B} COBADEFF, 12345, {A}"), &mut vendor));
        assert_eq!(Field::OtherBanks.of(&vendor), format!("{B} COBADEFF"));
        assert!(Field::OtherBanks.same(B, &format!("{B} COBADEFF")));
        assert!(Field::OtherBanks.same(&format!("{A}, {B}"), &format!("{B}, {A} BKAUATWW")));
        assert!(!Field::OtherBanks.same(A, &format!("{A}, {B}")));
        // Another known account becomes the main one, and the previous one stays known.
        assert!(Field::Bank.take(B, &mut vendor));
        assert_eq!(Field::Bank.of(&vendor), format!("{B} COBADEFF"));
        assert_eq!(Field::OtherBanks.of(&vendor), A);
        // An unknown one replaces it.
        assert!(Field::Bank.take("GB82WEST12345698765432", &mut vendor));
        assert_eq!(Field::OtherBanks.of(&vendor), A);
        assert!(Field::OtherBanks.take("", &mut vendor));
        assert_eq!(vendor.profile.ibans().count(), 1);
    }

    #[test]
    fn a_new_name_keeps_the_old_one_for_new_invoices() {
        let mut vendor = Vendor::new("org", "Acme");
        assert!(Field::Name.take("Acme GmbH", &mut vendor));
        assert_eq!(vendor.name, "Acme GmbH");
        assert_eq!(vendor.other_names, ["Acme"]);
        assert!(!Field::Name.take("", &mut vendor));
    }
}
