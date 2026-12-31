//! The kinds of files in which invoices arrive.
use super::content::{Invoice, Random};
use super::{page, xml};
use crate::pdf_text::{RunError, Tools};
use anyhow::{anyhow, Context, Result};
use image::{GrayImage, Luma};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Format {
    /// A PDF with text.
    Text,
    /// A PDF with only a picture of the page.
    Scan,
    /// A PDF with text and the invoice data in it, like ZUGFeRD and Factur-X.
    EInvoice,
    /// Only the invoice data, like an XRechnung.
    Xml,
}

impl Format {
    pub const ALL: [Self; 4] = [Self::Text, Self::Scan, Self::EInvoice, Self::Xml];

    pub fn name(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Scan => "scan",
            Self::EInvoice => "e_invoice",
            Self::Xml => "xml",
        }
    }

    pub fn has_data(self) -> bool {
        matches!(self, Self::EInvoice | Self::Xml)
    }
}

/// Whether the program that draws the page of a scan is installed.
pub fn can_scan() -> bool {
    Tools::from_env().find("pdftoppm").is_some()
}

/// The PDF of an invoice. This can wait for another program, so it must not run on an async worker.
pub fn render(invoice: &Invoice, edition: &str, format: Format) -> Result<Vec<u8>> {
    match format {
        Format::Text => page::render(invoice, edition, None),
        Format::EInvoice => page::render(invoice, edition, Some(xml::cii(invoice))),
        Format::Scan => scan(&page::render(invoice, edition, None)?, &{
            format!("{} {edition}", invoice.number)
        }),
        Format::Xml => {
            // The same way as an XML file from an email.
            let xml = xml::ubl(invoice, edition).into_bytes();
            let (mut files, mut problems) =
                crate::einvoice::intake(vec![("e-invoice.xml".into(), xml)], false);
            match (files.pop(), problems.pop()) {
                (Some(file), None) => Ok(file.pdf),
                (_, problem) => {
                    let problem = problem.map(|(_, problem)| problem).unwrap_or_default();
                    Err(anyhow!("Could not read the test e-invoice: {problem}"))
                }
            }
        }
    }
}

/// A page with 200 dots per inch.
const HEIGHT: &str = "2339";
const TIME: Duration = Duration::from_secs(20);

/// The page as an office scanner makes it: grey, a little crooked and with noise.
fn scan(pdf: &[u8], seed: &str) -> Result<Vec<u8>> {
    let folder = tempfile::tempdir()?;
    let (input, output) = (folder.path().join("page.pdf"), folder.path().join("page"));
    std::fs::write(&input, pdf)?;
    let (input, prefix) = input
        .to_str()
        .zip(output.to_str())
        .context("The path of the temporary folder is not readable")?;
    let options = ["-scale-to", HEIGHT, "-gray", "-singlefile", "-png"];
    let arguments = [&options[..], &[input, prefix]].concat();
    let tools = Tools::from_env();
    let drawn = tokio::runtime::Handle::current().block_on(tools.run("pdftoppm", &arguments, TIME));
    drawn.map_err(|error| match error {
        RunError::Missing => anyhow!("Scans need the program pdftoppm (Poppler)"),
        RunError::Failed(error) => anyhow!("Could not draw a scan: {error}"),
    })?;
    let page = std::fs::read(output.with_extension("png"))?;
    let page = crate::scan::decode_image(&page)?.into_luma8();
    let mut random = Random::of(seed);
    let page = worn(&page, &mut random);
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 60).encode_image(&page)?;
    crate::scan::picture_page(
        page.width(),
        page.height(),
        "/DeviceGray",
        "/DCTDecode",
        &jpeg,
    )
}

fn worn(page: &GrayImage, random: &mut Random) -> GrayImage {
    // Up to about half a degree.
    let slope = random.between(-90, 90) as f32 / 10_000.0;
    let (middle_x, middle_y) = (page.width() as f32 / 2.0, page.height() as f32 / 2.0);
    let dot = |x: i64, y: i64| {
        let inside = u32::try_from(x).ok().zip(u32::try_from(y).ok());
        let dot = inside.and_then(|(x, y)| page.get_pixel_checked(x, y));
        dot.map_or(255.0, |dot| f32::from(dot.0[0]))
    };
    GrayImage::from_fn(page.width(), page.height(), |x, y| {
        let (right, down) = (x as f32 - middle_x, y as f32 - middle_y);
        let from_x = middle_x + right + slope * down;
        let from_y = middle_y + down - slope * right;
        let (left, top) = (from_x.floor(), from_y.floor());
        let (part_x, part_y) = (from_x - left, from_y - top);
        let (left, top) = (left as i64, top as i64);
        let row = |y| dot(left, y) * (1.0 - part_x) + dot(left + 1, y) * part_x;
        let grey = row(top) * (1.0 - part_y) + row(top + 1) * part_y;
        // Paper is not quite white, and black is not quite black.
        let grey = 22.0 + grey * 0.88 + random.between(-7, 7) as f32;
        Luma([grey.clamp(0.0, 255.0) as u8])
    })
}
