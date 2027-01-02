//! `export_manifest.csv`: one line per payment (and tag, if the invoice is divided), one per file that no longer counts, and one
//! per reason why the month is incomplete.
use super::Run;
use crate::financial::contract::InvoiceKind;
use crate::model::VendorSource;

const COLUMNS: [&str; 29] = [
    "run_id",
    "revision",
    "status",
    "booking_month",
    "document_id",
    "erp_invoice_id",
    "transaction_id",
    "allocation_id",
    "bank_account",
    "supplier",
    "invoice_number",
    "invoice_date",
    "booking_date",
    "allocated_amount",
    "currency",
    "bank_amount",
    "bank_currency",
    "invoice_total",
    "other_months",
    "group_tag",
    "missing_groups",
    "path",
    "note",
    "supplier_source",
    "supplier_source_reference",
    "supplier_source_date",
    "supplier_name_changed",
    "document_type",
    "payment_amount",
];

/// The columns before the last two: where the supplier's name comes from.
fn credit(source: Option<&VendorSource>) -> [String; 4] {
    source.map_or_else(Default::default, |source| {
        [
            text(&source.source),
            text(&source.reference()),
            source.date(),
            if source.name_changed { "yes" } else { "no" }.into(),
        ]
    })
}

/// Quotes a value, and keeps spreadsheets from running text of an invoice as a formula.
fn text(value: &str) -> String {
    let formula = value.starts_with(['=', '+', '-', '@', '\t', '\r']);
    let value = value.replace('"', "\"\"");
    let guard = if formula { "'" } else { "" };
    if formula || value.contains(['"', ',', ';', '\n', '\r']) || value.trim() != value {
        format!("\"{guard}{value}\"")
    } else {
        value
    }
}

pub(super) fn render(run: &Run) -> Vec<u8> {
    // The mark tells Excel that the file is UTF-8.
    let mut out = String::from("\u{feff}");
    // Packages of earlier versions had no type, before that no sources, and before that no notes. A
    // repetition gives exactly the same file.
    let columns = match (&run.content.open, &run.content.sources) {
        // Only needed where several lines are one payment.
        _ if run.content.items.iter().any(|item| !item.shares.is_empty()) => COLUMNS.len(),
        _ if run.content.typed => COLUMNS.len() - 1,
        (_, Some(_)) => COLUMNS.len() - 2,
        (Some(_), None) => COLUMNS.len() - 6,
        (None, None) => COLUMNS.len() - 7,
    };
    let mut line = |fields: [String; COLUMNS.len()]| {
        out.push_str(&fields[..columns].join(","));
        out.push_str("\r\n");
    };
    line(COLUMNS.map(String::from));
    let content = &run.content;
    let revision = run.revision.to_string();
    for item in &content.items {
        let total = item.total.as_ref();
        // One line with the whole payment, or one for each tag with its part.
        let lines = item.payments.iter().flat_map(|payment| {
            let whole = item.shares.is_empty();
            let whole = whole.then_some((&item.tag, &payment.paid, &payment.bank_amount));
            let parts = item.shares.iter().zip(&payment.parts);
            let parts = parts.map(|(share, part)| (&share.tag, &part.paid, &part.bank_amount));
            let lines = whole.into_iter().chain(parts);
            lines.map(move |(tag, paid, bank)| (payment, tag, paid, bank))
        });
        for (payment, tag, paid, bank) in lines {
            let [source, reference, date, changed] = credit(content.source(&item.document));
            line([
                text(&run.id),
                revision.clone(),
                "exported".into(),
                content.month.clone(),
                text(&item.document),
                text(&item.record),
                text(&payment.transaction),
                text(&payment.allocation),
                text(&payment.account),
                text(&item.vendor),
                text(&item.invoice_number),
                text(&item.invoice_date),
                payment.booking_date.to_string(),
                // Checked decimals, so a minus sign is safe.
                paid.amount.clone(),
                paid.currency.clone(),
                bank.amount.clone(),
                bank.currency.clone(),
                total.map(|total| total.amount.clone()).unwrap_or_default(),
                item.other_months.join(" "),
                text(&tag.name),
                text(&item.missing_groups.join("; ")),
                text(&item.path),
                String::new(),
                source,
                reference,
                date,
                changed,
                match item.kind {
                    InvoiceKind::Invoice => "invoice",
                    InvoiceKind::CreditNote => "credit_note",
                }
                .into(),
                payment.paid.amount.clone(),
            ]);
        }
    }
    for file in &run.obsolete {
        let mut fields = [const { String::new() }; COLUMNS.len()];
        fields[0] = text(&run.id);
        fields[1] = revision.clone();
        fields[2] = file.status(content).into();
        fields[3] = content.month.clone();
        if !file.withheld {
            fields[4] = text(&file.document);
            fields[9] = text(&file.vendor);
            fields[10] = text(&file.invoice_number);
            fields[21] = text(&file.path);
            fields[23..27].clone_from_slice(&credit(file.source.as_ref()));
        }
        line(fields);
    }
    let reasons = content.open.is_some().then(|| content.reasons());
    for reason in reasons.into_iter().flatten() {
        let mut fields = [const { String::new() }; COLUMNS.len()];
        fields[0] = text(&run.id);
        fields[1] = revision.clone();
        fields[2] = "incomplete".into();
        fields[3] = content.month.clone();
        fields[22] = text(&reason);
        line(fields);
    }
    out.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::text;

    #[test]
    fn text_is_quoted_and_never_a_formula() {
        assert_eq!(text("Acme"), "Acme");
        assert_eq!(text("Acme, \"Inc\""), "\"Acme, \"\"Inc\"\"\"");
        assert_eq!(text("=HYPERLINK(1)"), "\"'=HYPERLINK(1)\"");
        assert_eq!(text("-1"), "\"'-1\"");
    }
}
