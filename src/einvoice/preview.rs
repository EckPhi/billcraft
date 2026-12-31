//! A readable page for an e-invoice that comes as XML only. The XML itself is attached to the PDF,
//! so nothing is lost and the document is read like any other one. The same XML always gives the
//! same bytes, which is how a file that arrives twice is found.
use super::{EInvoice, Kind};
use anyhow::{anyhow, Context, Result};
use krilla::embed::{AssociationKind, EmbeddedFile, MimeType};
use krilla::geom::Point;
use krilla::metadata::Metadata;
use krilla::page::PageSettings;
use krilla::text::{Font, TextDirection};
use krilla::Document;

const FONT: &[u8] = include_bytes!("../../assets/fonts/NotoSans-Regular.ttf");
/// A4.
const PAGE: (f32, f32) = (595.0, 842.0);
const MARGIN: f32 = 50.0;
const SIZE: f32 = 10.0;
const LINE: f32 = 16.0;
/// Characters that fit beside a label.
const WIDTH: usize = 62;

pub fn render(invoice: &EInvoice, xml: &[u8]) -> Result<Vec<u8>> {
    let font = Font::new(FONT.into(), 0).context("The font is invalid")?;
    let mut document = Document::new();
    document.set_metadata(
        Metadata::new()
            .title(format!("E-invoice {}", invoice.number))
            .creator("BillCraft".into())
            .document_id(crate::store::hex(&sha2::Digest::finalize(
                sha2::Digest::chain_update(<sha2::Sha256 as sha2::Digest>::new(), xml),
            ))),
    );
    document.embed_file(EmbeddedFile {
        path: "e-invoice.xml".into(),
        mime_type: MimeType::new("text/xml"),
        description: Some("The original e-invoice".into()),
        association_kind: AssociationKind::Source,
        data: xml.to_vec().into(),
        modification_date: None,
        compress: Some(true),
        location: None,
    });
    let lines = lines(invoice);
    let per_page = ((PAGE.1 - 2.0 * MARGIN) / LINE) as usize;
    for rows in lines.chunks(per_page) {
        let settings = PageSettings::from_wh(PAGE.0, PAGE.1).context("Invalid page size")?;
        let mut page = document.start_page_with(settings);
        let mut surface = page.surface();
        for (index, (label, value)) in rows.iter().enumerate() {
            let y = MARGIN + LINE * (index as f32 + 1.0);
            for (x, text) in [(MARGIN, label.as_str()), (MARGIN + 130.0, value.as_str())] {
                if !text.is_empty() {
                    let size = if value.is_empty() && index == 0 {
                        16.0
                    } else {
                        SIZE
                    };
                    let at = Point::from_xy(x, y);
                    surface.draw_text(at, font.clone(), size, text, false, TextDirection::Auto);
                }
            }
        }
        surface.finish();
        page.finish();
    }
    document
        .finish()
        .map_err(|error| anyhow!("Could not create the preview: {error:?}"))
}

/// Label and value of each line. A long value goes on below.
fn lines(invoice: &EInvoice) -> Vec<(String, String)> {
    let title = match invoice.kind {
        Kind::Invoice => "Invoice",
        Kind::CreditNote => "Credit note",
        Kind::ProForma => "Pro forma invoice",
    };
    let money = |amount: &Option<String>| {
        let amount = amount.as_ref()?;
        let currency = invoice.currency.as_deref().unwrap_or_default();
        Some(format!("{amount} {currency}").trim().to_owned())
    };
    let mut lines = vec![(title.to_owned(), String::new()), Default::default()];
    let mut add = |label: &str, value: Option<String>| {
        let Some(value) = value else { return };
        let characters: Vec<char> = value.chars().collect();
        for (index, part) in characters.chunks(WIDTH).enumerate() {
            let label = if index == 0 { label } else { "" };
            lines.push((label.to_owned(), part.iter().collect()));
        }
    };
    add("Invoice number", Some(invoice.number.clone()));
    add("Date", invoice.date.clone());
    add("Due date", invoice.due_date.clone());
    add("Supplier", invoice.supplier.clone());
    add("Address", invoice.address.clone());
    add("VAT number", invoice.vat_id.clone());
    add("Tax number", invoice.tax_id.clone());
    add("Email", invoice.email.clone());
    add("Recipient", invoice.recipient.clone());
    add("Order", invoice.order.clone());
    add("Credited invoice", invoice.credited_invoice.clone());
    add("Subtotal", money(&invoice.subtotal));
    add("Total", money(&invoice.total));
    add("Amount due", money(&invoice.payable));
    add("Payee", invoice.payee.clone());
    for account in &invoice.accounts {
        add("IBAN", Some(account.iban.clone()));
        add("BIC", account.bic.clone());
    }
    add("Reference", invoice.reference.clone());
    for item in &invoice.items {
        let quantity = item
            .quantity
            .as_ref()
            .map(|quantity| format!("{quantity} × "));
        let amount = money(&item.amount).map(|amount| format!(": {amount}"));
        let text = format!(
            "{}{}{}",
            quantity.unwrap_or_default(),
            item.name,
            amount.unwrap_or_default()
        );
        add("Item", Some(text));
    }
    lines.push(Default::default());
    lines.push((
        format!(
            "BillCraft made this page from the {} file, which is attached to this PDF.",
            invoice.format
        ),
        String::new(),
    ));
    lines
}
