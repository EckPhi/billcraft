//! Builds the query a provider receives from the seller details a reviewer confirmed. Only fields
//! that the package declares and the organization approved can leave BillCraft.
use super::contract_v2::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SellerEvidence {
    pub jurisdiction: String,
    pub identifier: Option<Identifier>,
    pub legal_name: String,
    pub lookup_holder: Option<String>,
    pub trading_name: String,
    pub locality: String,
    pub street: String,
    pub postal_code: String,
    pub company_type: String,
    pub registered_office: String,
    pub branch: String,
    pub trade_location: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Identifier {
    pub namespace: String,
    /// As printed on the invoice.
    pub value: String,
}

/// The optional disclosures an organization approved when it activated a provider.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Approval {
    pub match_fields: Vec<MatchField>,
    pub requester_vat: bool,
}

impl Approval {
    pub fn is_declared_by(&self, caps: &Capabilities) -> bool {
        (!self.requester_vat || caps.requester_vat)
            && self
                .match_fields
                .iter()
                .all(|field| caps.match_fields.iter().any(|item| item.field == *field))
    }
}

/// `requester` is the organization's own VAT number.
pub fn select(
    seller: &SellerEvidence,
    caps: &Capabilities,
    approval: &Approval,
    requester: &str,
) -> Result<SupplierQuery, &'static str> {
    let jurisdiction = jurisdiction(seller, caps)?;
    let supported = seller.identifier.as_ref().and_then(|id| {
        let item = caps
            .identifiers
            .iter()
            .find(|i| i.namespace == id.namespace)?;
        Some((id, item))
    });
    let Some((id, supported)) = supported else {
        return select_name(seller, caps);
    };
    let holder = seller
        .lookup_holder
        .as_deref()
        .unwrap_or(&seller.legal_name);
    if id.value.trim().is_empty() || (supported.requires_holder && !valid_text(holder)) {
        return Err("identifier_or_holder_required");
    }
    let vat = supported.format == IdentifierFormat::Vat;
    let value = if vat {
        vat_number(&id.value, Some(&jurisdiction))?
    } else if valid_text(&id.value) {
        id.value.trim().to_owned()
    } else {
        return Err("identifier_or_holder_required");
    };
    Ok(SupplierQuery::Identifier {
        namespace: supported.namespace.clone(),
        value,
        holder: supported.requires_holder.then(|| holder.trim().to_owned()),
        match_fields: if vat {
            match_inputs(seller, caps, approval, &jurisdiction)?
        } else {
            Vec::new()
        },
        requester_vat: (vat && caps.requester_vat && approval.requester_vat)
            .then(|| requester_vat(requester))
            .transpose()?,
        jurisdiction,
    })
}

pub fn select_name(
    seller: &SellerEvidence,
    caps: &Capabilities,
) -> Result<SupplierQuery, &'static str> {
    let jurisdiction = jurisdiction(seller, caps)?;
    if caps.name_and_locality && valid_text(&seller.legal_name) && valid_text(&seller.locality) {
        return Ok(SupplierQuery::NameLocation {
            jurisdiction,
            name: seller.legal_name.trim().to_owned(),
            locality: seller.locality.trim().to_owned(),
        });
    }
    Err("supported_identifier_or_targeted_name_required")
}

/// A search for a new vendor: by name, or the current record of a company that was found.
pub fn select_company(
    seller: &SellerEvidence,
    caps: &Capabilities,
    approval: &Approval,
    requester: &str,
) -> Result<SupplierQuery, &'static str> {
    if caps.company_search.is_none() {
        return Err("company_search_unsupported");
    }
    if let Some(record) = &seller.identifier {
        let mut namespaces = caps.identifiers.iter().map(|item| &item.namespace);
        return if namespaces.any(|namespace| *namespace == record.namespace) {
            select(seller, caps, approval, requester)
        } else {
            Err("supported_identifier_or_targeted_name_required")
        };
    }
    let locality = seller.locality.trim();
    if !valid_text(&seller.legal_name) || !(locality.is_empty() || valid_text(locality)) {
        return Err("company_name_required");
    }
    Ok(SupplierQuery::NameLocation {
        jurisdiction: jurisdiction(seller, caps)?,
        name: seller.legal_name.trim().to_owned(),
        locality: locality.to_owned(),
    })
}

/// The organization's VAT number in the form a provider receives.
pub fn requester_vat(printed: &str) -> Result<String, &'static str> {
    vat_number(printed, None).map_err(|_| "requester_vat_required")
}

fn jurisdiction(seller: &SellerEvidence, caps: &Capabilities) -> Result<String, &'static str> {
    caps.jurisdictions
        .iter()
        .find(|code| code.eq_ignore_ascii_case(seller.jurisdiction.trim()))
        .cloned()
        .ok_or("unsupported_jurisdiction")
}

fn valid_text(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 300 && !value.chars().any(char::is_control)
}

/// Removes the separators people print in VAT numbers. Every other character must already be
/// usable, because replacing one could turn a misread number into someone else's.
fn vat_number(printed: &str, jurisdiction: Option<&str>) -> Result<String, &'static str> {
    if printed.len() > 300 {
        return Err("vat_number_unreadable");
    }
    let mut number = String::new();
    for c in printed.chars() {
        match c {
            // Irish numbers can contain + and *.
            'a'..='z' | 'A'..='Z' | '0'..='9' | '+' | '*' => number.push(c.to_ascii_uppercase()),
            '.' | '-' | '\u{ad}' | '\u{2010}'..='\u{2013}' | '\u{2212}' => {}
            c if c.is_whitespace() => {}
            _ => return Err("vat_number_unreadable"),
        }
    }
    if !(4..=20).contains(&number.len()) {
        return Err("vat_number_unreadable");
    }
    // Greek VAT numbers start with EL, but some invoices print the ISO code.
    let greek = |code: &str| matches!(code, "GR" | "EL");
    if greek(&number[..2]) {
        number.replace_range(..2, "EL");
    }
    let prefix = &number[..2];
    let expected = match jurisdiction {
        Some(code) if greek(code) => prefix == "EL",
        Some(code) => prefix == code,
        None => prefix.bytes().all(|b| b.is_ascii_uppercase()),
    };
    if expected {
        Ok(number)
    } else {
        Err("vat_prefix_required")
    }
}

fn match_inputs(
    seller: &SellerEvidence,
    caps: &Capabilities,
    approval: &Approval,
    jurisdiction: &str,
) -> Result<Vec<MatchInput>, &'static str> {
    let mut inputs = Vec::new();
    for item in &caps.match_fields {
        let value = seller_value(seller, item.field).trim();
        if value.is_empty()
            || !approval.match_fields.contains(&item.field)
            || !item.jurisdictions.iter().any(|code| code == jurisdiction)
        {
            continue;
        }
        if !valid_text(value) {
            return Err("match_field_invalid");
        }
        let value = if item.field == MatchField::CompanyType {
            company_type(value, jurisdiction).ok_or("company_type_invalid")?
        } else {
            value.to_owned()
        };
        inputs.push(MatchInput {
            field: item.field,
            value,
        });
    }
    Ok(inputs)
}

fn seller_value(seller: &SellerEvidence, field: MatchField) -> &str {
    match field {
        MatchField::LegalName => &seller.legal_name,
        MatchField::Street => &seller.street,
        MatchField::PostalCode => &seller.postal_code,
        MatchField::City => &seller.locality,
        MatchField::CompanyType => &seller.company_type,
    }
}

fn company_type(value: &str, jurisdiction: &str) -> Option<String> {
    let value = value.to_ascii_uppercase();
    let code = value.strip_prefix(jurisdiction)?.strip_prefix('-')?;
    ((1..=4).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_alphanumeric()))
        .then_some(value)
}
