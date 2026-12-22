use super::*;

pub(super) async fn list(State(web): S, headers: HeaderMap) -> ApiResult {
    let org = org_of(&web, &headers)?;
    Ok(Json(web.app.store.read(|s| {
        json!(s
            .vendors
            .iter()
            .filter(|vendor| vendor.org_id == org.id)
            .collect::<Vec<_>>())
    })))
}

#[derive(Deserialize, Default)]
pub(super) struct VendorInput {
    name: Option<String>,
    contact_email: Option<String>,
    website: Option<String>,
    postal_address: Option<String>,
    tax_id: Option<String>,
    vat_id: Option<String>,
    iban: Option<String>,
    bic: Option<String>,
    domains: Option<Vec<String>>,
    sender_addresses: Option<Vec<String>>,
}

impl VendorInput {
    fn apply(
        self,
        vendor: &mut Vendor,
        others: &[Vendor],
    ) -> Result<(), (StatusCode, Json<Value>)> {
        if let Some(name) = self.name {
            vendor.name = name.trim().into();
        }
        if vendor.name.is_empty() {
            return Err(bad("Enter a vendor name"));
        }
        for (field, input) in [
            (&mut vendor.profile.contact_email, self.contact_email),
            (&mut vendor.profile.website, self.website),
            (&mut vendor.profile.postal_address, self.postal_address),
            (&mut vendor.profile.tax_id, self.tax_id),
            (&mut vendor.profile.vat_id, self.vat_id),
            (&mut vendor.profile.bic, self.bic),
        ] {
            if let Some(input) = input {
                *field = input.trim().into();
            }
        }
        if let Some(iban) = self.iban {
            vendor.profile.iban = if iban.trim().is_empty() {
                String::new()
            } else {
                crate::payment::normalize("iban", &iban).ok_or_else(|| bad("Enter a valid IBAN"))?
            };
        }
        if let Some(domains) = self.domains {
            vendor.domains = domains
                .iter()
                .map(|domain| domain.trim().to_ascii_lowercase())
                .filter(|domain| !domain.is_empty())
                .collect();
        }
        if let Some(addresses) = self.sender_addresses {
            let mut normalized = Vec::new();
            for entry in addresses {
                let address = crate::email::sender_address(&entry)
                    .ok_or_else(|| bad("Enter a valid sender email address"))?;
                if !vendor.sender_addresses.contains(&address)
                    && others.iter().any(|other| {
                        other.org_id == vendor.org_id
                            && other.id != vendor.id
                            && other
                                .sender_addresses
                                .iter()
                                .any(|entry| entry.eq_ignore_ascii_case(&address))
                    })
                {
                    return Err(err(
                        StatusCode::CONFLICT,
                        format!("{address} is already assigned to another vendor"),
                    ));
                }
                if !normalized.contains(&address) {
                    normalized.push(address);
                }
            }
            vendor.sender_addresses = normalized;
        }
        Ok(())
    }

    fn create(
        self,
        org_id: &str,
        state: &mut crate::model::State,
    ) -> Result<Vendor, (StatusCode, Json<Value>)> {
        if !state.organizations.iter().any(|org| org.id == org_id) {
            return Err(err(StatusCode::NOT_FOUND, "Unknown organization"));
        }
        let mut vendor = Vendor::new(org_id, "");
        self.apply(&mut vendor, &state.vendors)?;
        state.vendors.push(vendor.clone());
        Ok(vendor)
    }
}

pub(super) async fn create(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<VendorInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let vendor = web
        .app
        .store
        .update_documents(|state| input.create(&org.id, state))
        .map_err(storage_failure)??;
    Ok(Json(json!(vendor)))
}

#[derive(Deserialize)]
pub(super) struct VendorEdit {
    #[serde(flatten)]
    profile: VendorInput,
    acceptance: Option<Acceptance>,
}

pub(super) async fn edit(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<VendorEdit>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let accepted = web
        .app
        .store
        .update_documents(|state| {
            let index = state
                .vendors
                .iter()
                .position(|v| v.id == id && v.org_id == org.id)
                .ok_or_else(|| err(StatusCode::NOT_FOUND, "Vendor not found"))?;
            let mut vendor = state.vendors[index].clone();
            input.profile.apply(&mut vendor, &state.vendors)?;
            let name_changed = vendor.name != state.vendors[index].name;
            if let Some(acceptance) = &input.acceptance {
                vendor.acceptance = acceptance.clone();
            }
            let mut accepted = Vec::new();
            if name_changed || input.acceptance.is_some() {
                for doc in state.documents.iter_mut().filter(|doc| {
                    doc.org_id == org.id && doc.vendor_id.as_deref() == Some(id.as_str())
                }) {
                    if name_changed {
                        doc.vendor.clone_from(&vendor.name);
                    }
                    if doc.status == DocStatus::Pending {
                        match input.acceptance {
                            Some(Acceptance::AutoAccepted) => {
                                doc.status = DocStatus::Accepted;
                                accepted.push(doc.id.clone());
                            }
                            Some(Acceptance::Ignored) => doc.status = DocStatus::Ignored,
                            _ => {}
                        }
                    }
                }
            }
            state.vendors[index] = vendor;
            Ok(accepted)
        })
        .map_err(storage_failure)??;
    for id in accepted {
        web.app.auto_export(id);
    }
    ok()
}

pub(super) async fn remove(State(web): S, headers: HeaderMap, Path(id): Path<String>) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let disabled =
        web.app
            .store
            .update_documents(|state| {
                let index = state
                    .vendors
                    .iter()
                    .position(|v| v.id == id && v.org_id == org.id)
                    .ok_or_else(|| err(StatusCode::NOT_FOUND, "Vendor not found"))?;
                state.vendors.remove(index);
                for doc in state.documents.iter_mut().filter(|doc| {
                    doc.org_id == org.id && doc.vendor_id.as_deref() == Some(id.as_str())
                }) {
                    doc.vendor_id = None;
                }
                Ok(crate::rules::disable_for_vendor(state, &id))
            })
            .map_err(storage_failure)??;
    web.app.store.rules_wanted.notify_one();
    Ok(Json(json!({"ok": true, "disabled_rules": disabled})))
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Assignment {
    Select { vendor_id: String },
    Create { vendor: Box<VendorInput> },
    Clear,
}

#[derive(Deserialize)]
pub(super) struct AssignmentInput {
    previous_vendor_id: Option<String>,
    #[serde(flatten)]
    assignment: Assignment,
}

pub(super) async fn assign(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<AssignmentInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let vendor = web
        .app
        .store
        .update_documents(|state| {
            let index = state
                .documents
                .iter()
                .position(|doc| doc.id == id && doc.org_id == org.id && doc.deleted_at.is_none())
                .ok_or_else(|| err(StatusCode::NOT_FOUND, "Invoice not found"))?;
            let doc = &state.documents[index];
            if doc.status != DocStatus::Pending || doc.vendor_id != input.previous_vendor_id {
                return Err(err(
                    StatusCode::CONFLICT,
                    "The Inbox invoice changed. Reload it and try again.",
                ));
            }
            let vendor = match input.assignment {
                Assignment::Select { vendor_id } => Some(
                    state
                        .vendors
                        .iter()
                        .find(|vendor| vendor.id == vendor_id && vendor.org_id == org.id)
                        .cloned()
                        .ok_or_else(|| err(StatusCode::NOT_FOUND, "Vendor not found"))?,
                ),
                Assignment::Create { vendor } => Some(vendor.create(&org.id, state)?),
                Assignment::Clear => None,
            };
            let doc = &mut state.documents[index];
            use crate::payment::invoice::{field_values, record_field_sources, FieldSource};
            let previous_fields = field_values(doc);
            doc.vendor_id = vendor.as_ref().map(|vendor| vendor.id.clone());
            doc.vendor = vendor
                .as_ref()
                .map(|vendor| vendor.name.clone())
                .unwrap_or_default();
            doc.metadata.remove("vendor_match_ambiguous");
            record_field_sources(
                doc,
                &previous_fields,
                [("vendor".into(), Some(FieldSource::Manual))].into(),
                &Value::Null,
            )
            .expect("manual source requires no extraction evidence");
            let doc = doc.clone();
            crate::rules::refresh(state, index, &|| pdf_text_for_rules(&web.app.store, &doc));
            Ok(vendor)
        })
        .map_err(storage_failure)??;
    Ok(Json(json!({"vendor": vendor})))
}

#[derive(Deserialize)]
pub(super) struct LookupInput {
    number: String,
    holder: String,
}

pub(super) async fn lookup(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<LookupInput>,
) -> ApiResult {
    org_for_write(&web, &headers)?;
    let number = input.number.trim();
    let holder = input.holder.trim();
    if !(1..=10).contains(&number.len()) || !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(bad("Enter a GISA number of up to 10 digits"));
    }
    if holder.is_empty() || holder.len() > 300 || holder.chars().any(char::is_control) {
        return Err(bad(
            "Enter the registered company name or the holder's surname",
        ));
    }
    let unavailable = || {
        err(
            StatusCode::BAD_GATEWAY,
            "GISA lookup is unavailable. You can still enter the vendor details manually.",
        )
    };
    let xml_name = holder
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| unavailable())?;
    let mut response = client
        .post("https://www.gisa.gv.at/gisa-svc-public/GisaPublicV1.svc/xml/Gewerbe")
        .header(header::CONTENT_TYPE, "application/xml; charset=utf-8")
        .body(format!(
            "<GewerbeRequest><GISAZahl>{number}</GISAZahl><Name>{xml_name}</Name></GewerbeRequest>"
        ))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|_| unavailable())?;
    let mut xml = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| unavailable())? {
        if xml.len() + chunk.len() > 128 * 1024 {
            return Err(unavailable());
        }
        xml.extend_from_slice(&chunk);
    }
    let xml = std::str::from_utf8(&xml).map_err(|_| unavailable())?;
    let result = parse_gisa(xml).ok_or_else(unavailable)?;
    Ok(Json(result))
}

fn parse_gisa(xml: &str) -> Option<Value> {
    use roxmltree::Node;
    fn child<'a, 'input>(node: Node<'a, 'input>, tag: &str) -> Option<Node<'a, 'input>> {
        node.children().find(|element| element.has_tag_name(tag))
    }
    fn value<'a>(node: Node<'a, '_>, tag: &str) -> &'a str {
        child(node, tag)
            .and_then(|element| element.text())
            .unwrap_or_default()
            .trim()
    }
    fn join(parts: &[&str], separator: &str) -> String {
        parts
            .iter()
            .copied()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(separator)
    }

    let xml = roxmltree::Document::parse(xml).ok()?;
    let root = xml.root_element();
    if !root.has_tag_name("GewerbeResponse") {
        return None;
    }
    match value(child(root, "Status")?, "Code") {
        "0" => {}
        "1" | "2" => return Some(Value::Null),
        _ => return None,
    }
    let record = child(root, "Gewerbe")?;
    let number = value(record, "GISAZahl");
    if number.is_empty() {
        return None;
    }
    let holder = child(record, "Inhaber")?;
    let name = if let Some(company) = child(holder, "JurPerson") {
        value(company, "Firmenname").to_owned()
    } else {
        let person = child(holder, "NatPerson")?;
        join(
            &[value(person, "Vorname"), value(person, "Familienname")],
            " ",
        )
    };
    let address = child(record, "Standort")
        .map(|location| {
            let street = join(
                &[value(location, "Strasse"), value(location, "Hausnummer")],
                " ",
            );
            let city = join(&[value(location, "PLZ"), value(location, "Ort")], " ");
            join(&[&street, &city, value(location, "Staat")], "\n")
        })
        .unwrap_or_default();
    Some(json!({
        "number": number,
        "source": "GISA · Austrian Business Licence Information System",
        "retrieved_at": Utc::now(),
        "name": name,
        "trade_location": address,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gisa_lookup_extracts_reviewable_fields() {
        let response = r#"<GewerbeResponse xmlns="urn:example">
            <Status><Code>0</Code></Status>
            <Gewerbe><GISAZahl>12345</GISAZahl>
                <Inhaber><JurPerson><Firmenname>Haas &amp; Söhne</Firmenname></JurPerson></Inhaber>
                <Standort><Strasse>Hauptstraße</Strasse><Hausnummer>2</Hausnummer><PLZ>4020</PLZ>
                    <Ort>Linz</Ort><Staat>Österreich</Staat></Standort>
            </Gewerbe>
        </GewerbeResponse>"#;
        let result = parse_gisa(response).unwrap();
        assert_eq!(result["number"], "12345");
        assert_eq!(result["name"], "Haas & Söhne");
        assert_eq!(
            result["trade_location"],
            "Hauptstraße 2\n4020 Linz\nÖsterreich"
        );
        assert_eq!(
            parse_gisa("<GewerbeResponse><Status><Code>2</Code></Status></GewerbeResponse>"),
            Some(Value::Null)
        );
        assert!(
            parse_gisa("<GewerbeResponse><Status><Code>6</Code></Status></GewerbeResponse>")
                .is_none()
        );
        assert!(parse_gisa("<html/>").is_none());
    }
}
