//! What an invoice needs before someone accepts it.

use crate::model::Document;

/// The names of the values that are still missing. The command line uses the same names.
/// Nobody pays a credit note, and another kind of document needs nothing.
pub fn missing(doc: &Document) -> Vec<&'static str> {
    if doc.doc_type == "other" {
        return Vec::new();
    }
    let empty = |value: Option<&str>| value.is_none_or(|value| value.trim().is_empty());
    let open = doc.invoice_details.payment_method().is_none();
    let values = [
        ("vendor", empty(doc.vendor_id.as_deref())),
        ("number", empty(Some(&doc.invoice_id))),
        ("date", empty(Some(&doc.date))),
        ("total", doc.amount.is_none()),
        ("currency", empty(doc.currency.as_deref())),
        ("payment", doc.doc_type == "invoice" && open),
    ];
    let missing = values.into_iter().filter(|(_, missing)| *missing);
    missing.map(|(name, _)| name).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn doc(change: Value) -> Document {
        let mut doc = json!({"id": "doc", "type": "invoice", "date": "2026-12-01", "vendor": "Acme",
            "vendor_id": "acme", "invoice_id": "1", "amount": 0.0, "currency": "EUR", "pdf_file": "",
            "provider": "scan", "created_at": "2026-12-01T00:00:00Z",
            "invoice_details": {"fields": {"payment_method": "transfer"}}});
        let fields = doc.as_object_mut().unwrap();
        fields.extend(change.as_object().unwrap().clone());
        serde_json::from_value(doc).unwrap()
    }

    #[test]
    fn every_value_of_an_invoice_is_needed() {
        assert!(missing(&doc(json!({}))).is_empty());
        for (change, name) in [
            (json!({"vendor_id": null}), "vendor"),
            (json!({"invoice_id": " "}), "number"),
            (json!({"date": ""}), "date"),
            (json!({"amount": null}), "total"),
            (json!({"currency": ""}), "currency"),
            (
                json!({"invoice_details": {"fields": {"payment_method": null}}}),
                "payment",
            ),
        ] {
            assert_eq!(missing(&doc(change)), [name]);
        }
    }

    #[test]
    fn only_an_invoice_needs_a_way_to_pay() {
        let open = |kind: &str| doc(json!({"type": kind, "invoice_details": {}, "currency": null}));
        assert_eq!(missing(&open("invoice")), ["currency", "payment"]);
        assert_eq!(missing(&open("refund")), ["currency"]);
        assert!(missing(&open("other")).is_empty());
    }
}
