//! The data of a test invoice as XML, in both forms that EN 16931 allows.
use super::content::{decimal, Country, Invoice, Item, Language, Tax};
use chrono::NaiveDate;
use std::fmt::Write;

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

struct Place {
    street: String,
    code: Option<String>,
    city: String,
    country: &'static str,
}

fn place(invoice: &Invoice) -> Place {
    let supplier = &invoice.supplier;
    let town = supplier.town.as_str();
    let (code, city) = match supplier.country {
        Country::Austria | Country::Germany => town.split_once(' '),
        Country::Britain => town.split_once(" ZZ").map(|(city, code)| (code, city)),
        Country::Ireland => None,
    }
    .map_or((None, town), |(code, city)| (Some(code), city));
    Place {
        street: escape(&supplier.street),
        code: code.map(|code| match supplier.country {
            Country::Britain => format!("ZZ{code}"),
            _ => code.into(),
        }),
        city: escape(city.trim_end_matches(", Ireland")),
        country: match supplier.country {
            Country::Austria => "AT",
            Country::Germany => "DE",
            Country::Ireland => "IE",
            Country::Britain => "GB",
        },
    }
}

/// The customer that the pages name as well.
fn customer(invoice: &Invoice) -> [&'static str; 5] {
    match invoice.supplier.language {
        Language::German => [
            "Musterkunde GmbH",
            "Beispielweg 1",
            "0000",
            "Musterstadt",
            "AT",
        ],
        Language::English => [
            "Sample Customer Ltd",
            "1 Example Road",
            "0000",
            "Sampletown",
            "IE",
        ],
    }
}

/// Zero-rated or with the usual rules.
fn category(rate: i64) -> &'static str {
    match rate {
        0 => "Z",
        _ => "S",
    }
}

fn type_code(invoice: &Invoice) -> &'static str {
    match invoice.credit {
        true => "381",
        false => "380",
    }
}

fn vat(invoice: &Invoice) -> i64 {
    invoice.taxes().iter().map(|tax| tax.tax).sum()
}

/// UN/CEFACT CII, the form inside ZUGFeRD and Factur-X.
pub fn cii(invoice: &Invoice) -> String {
    let day = |date: NaiveDate| {
        let date = date.format("%Y%m%d");
        format!(r#"<udt:DateTimeString format="102">{date}</udt:DateTimeString>"#)
    };
    let line = |(index, item): (usize, &Item)| {
        format!(
            r#"
    <ram:IncludedSupplyChainTradeLineItem>
      <ram:AssociatedDocumentLineDocument><ram:LineID>{}</ram:LineID></ram:AssociatedDocumentLineDocument>
      <ram:SpecifiedTradeProduct><ram:Name>{}</ram:Name></ram:SpecifiedTradeProduct>
      <ram:SpecifiedLineTradeAgreement><ram:NetPriceProductTradePrice><ram:ChargeAmount>{}</ram:ChargeAmount></ram:NetPriceProductTradePrice></ram:SpecifiedLineTradeAgreement>
      <ram:SpecifiedLineTradeDelivery><ram:BilledQuantity unitCode="C62">{}</ram:BilledQuantity></ram:SpecifiedLineTradeDelivery>
      <ram:SpecifiedLineTradeSettlement><ram:ApplicableTradeTax><ram:TypeCode>VAT</ram:TypeCode><ram:CategoryCode>{}</ram:CategoryCode><ram:RateApplicablePercent>{}</ram:RateApplicablePercent></ram:ApplicableTradeTax><ram:SpecifiedTradeSettlementLineMonetarySummation><ram:LineTotalAmount>{}</ram:LineTotalAmount></ram:SpecifiedTradeSettlementLineMonetarySummation></ram:SpecifiedLineTradeSettlement>
    </ram:IncludedSupplyChainTradeLineItem>"#,
            index + 1,
            escape(&item.name),
            decimal(item.price),
            item.quantity,
            category(item.rate),
            item.rate,
            decimal(item.net()),
        )
    };
    let tax = |tax: &Tax| {
        format!(
            r#"
      <ram:ApplicableTradeTax><ram:CalculatedAmount>{}</ram:CalculatedAmount><ram:TypeCode>VAT</ram:TypeCode><ram:BasisAmount>{}</ram:BasisAmount><ram:CategoryCode>{}</ram:CategoryCode><ram:RateApplicablePercent>{}</ram:RateApplicablePercent></ram:ApplicableTradeTax>"#,
            decimal(tax.tax),
            decimal(tax.net),
            category(tax.rate),
            tax.rate,
        )
    };
    let supplier = &invoice.supplier;
    let place = place(invoice);
    let code = place
        .code
        .map(|code| format!("<ram:PostcodeCode>{code}</ram:PostcodeCode>"));
    let [buyer, buyer_street, buyer_code, buyer_city, buyer_country] = customer(invoice);
    let currency = supplier.country.currency();
    let number = escape(&invoice.number);
    let mut settlement = format!(
        "
      <ram:PaymentReference>{number}</ram:PaymentReference>
      <ram:InvoiceCurrencyCode>{currency}</ram:InvoiceCurrencyCode>"
    );
    if !invoice.credit {
        let _ = write!(
            settlement,
            "
      <ram:SpecifiedTradeSettlementPaymentMeans><ram:TypeCode>58</ram:TypeCode><ram:PayeePartyCreditorFinancialAccount><ram:IBANID>{}</ram:IBANID></ram:PayeePartyCreditorFinancialAccount><ram:PayeeSpecifiedCreditorFinancialInstitution><ram:BICID>{}</ram:BICID></ram:PayeeSpecifiedCreditorFinancialInstitution></ram:SpecifiedTradeSettlementPaymentMeans>",
            supplier.iban, supplier.bic
        );
    }
    settlement.extend(invoice.taxes().iter().map(tax));
    if let Some((from, through)) = invoice.period {
        let _ = write!(
            settlement,
            "
      <ram:BillingSpecifiedPeriod><ram:StartDateTime>{}</ram:StartDateTime><ram:EndDateTime>{}</ram:EndDateTime></ram:BillingSpecifiedPeriod>",
            day(from),
            day(through)
        );
    }
    if let Some(due) = invoice.due {
        let _ = write!(
            settlement,
            "
      <ram:SpecifiedTradePaymentTerms><ram:DueDateDateTime>{}</ram:DueDateDateTime></ram:SpecifiedTradePaymentTerms>",
            day(due)
        );
    }
    let (net, total) = (decimal(invoice.net()), decimal(invoice.total()));
    let _ = write!(
        settlement,
        r#"
      <ram:SpecifiedTradeSettlementHeaderMonetarySummation><ram:LineTotalAmount>{net}</ram:LineTotalAmount><ram:TaxBasisTotalAmount>{net}</ram:TaxBasisTotalAmount><ram:TaxTotalAmount currencyID="{currency}">{}</ram:TaxTotalAmount><ram:GrandTotalAmount>{total}</ram:GrandTotalAmount><ram:DuePayableAmount>{total}</ram:DuePayableAmount></ram:SpecifiedTradeSettlementHeaderMonetarySummation>"#,
        decimal(vat(invoice))
    );
    if let Some((credited, _)) = &invoice.credited {
        let credited = escape(credited);
        let _ = write!(
            settlement,
            "
      <ram:InvoiceReferencedDocument><ram:IssuerAssignedID>{credited}</ram:IssuerAssignedID></ram:InvoiceReferencedDocument>"
        );
    }
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<rsm:CrossIndustryInvoice xmlns:rsm="urn:un:unece:uncefact:data:standard:CrossIndustryInvoice:100" xmlns:ram="urn:un:unece:uncefact:data:standard:ReusableAggregateBusinessInformationEntity:100" xmlns:udt="urn:un:unece:uncefact:data:standard:UnqualifiedDataType:100">
  <rsm:ExchangedDocumentContext><ram:GuidelineSpecifiedDocumentContextParameter><ram:ID>urn:cen.eu:en16931:2017</ram:ID></ram:GuidelineSpecifiedDocumentContextParameter></rsm:ExchangedDocumentContext>
  <rsm:ExchangedDocument><ram:ID>{number}</ram:ID><ram:TypeCode>{}</ram:TypeCode><ram:IssueDateTime>{}</ram:IssueDateTime><ram:IncludedNote><ram:Content>TEST</ram:Content></ram:IncludedNote></rsm:ExchangedDocument>
  <rsm:SupplyChainTradeTransaction>{}
    <ram:ApplicableHeaderTradeAgreement>
      <ram:SellerTradeParty><ram:Name>{}</ram:Name><ram:PostalTradeAddress>{}<ram:LineOne>{}</ram:LineOne><ram:CityName>{}</ram:CityName><ram:CountryID>{}</ram:CountryID></ram:PostalTradeAddress><ram:URIUniversalCommunication><ram:URIID schemeID="EM">billing@{}</ram:URIID></ram:URIUniversalCommunication><ram:SpecifiedTaxRegistration><ram:ID schemeID="VA">{}</ram:ID></ram:SpecifiedTaxRegistration></ram:SellerTradeParty>
      <ram:BuyerTradeParty><ram:Name>{buyer}</ram:Name><ram:PostalTradeAddress><ram:PostcodeCode>{buyer_code}</ram:PostcodeCode><ram:LineOne>{buyer_street}</ram:LineOne><ram:CityName>{buyer_city}</ram:CityName><ram:CountryID>{buyer_country}</ram:CountryID></ram:PostalTradeAddress></ram:BuyerTradeParty>
    </ram:ApplicableHeaderTradeAgreement>
    <ram:ApplicableHeaderTradeDelivery/>
    <ram:ApplicableHeaderTradeSettlement>{settlement}
    </ram:ApplicableHeaderTradeSettlement>
  </rsm:SupplyChainTradeTransaction>
</rsm:CrossIndustryInvoice>
"#,
        type_code(invoice),
        day(invoice.date),
        invoice
            .items
            .iter()
            .enumerate()
            .map(line)
            .collect::<String>(),
        escape(&supplier.name),
        code.unwrap_or_default(),
        place.street,
        place.city,
        place.country,
        supplier.domain,
        supplier.vat_id,
    )
}

/// UBL, a form of XRechnung and Peppol. `edition` tells two files with the same invoice apart.
pub fn ubl(invoice: &Invoice, edition: &str) -> String {
    let supplier = &invoice.supplier;
    let currency = supplier.country.currency();
    let money = |name: &str, cents: i64| {
        let amount = decimal(cents);
        format!(r#"<cbc:{name} currencyID="{currency}">{amount}</cbc:{name}>"#)
    };
    let tax_category = |tag: &str, rate: i64| {
        let category = category(rate);
        format!("<cac:{tag}><cbc:ID>{category}</cbc:ID><cbc:Percent>{rate}</cbc:Percent><cac:TaxScheme><cbc:ID>VAT</cbc:ID></cac:TaxScheme></cac:{tag}>")
    };
    let (root, quantity) = match invoice.credit {
        true => ("CreditNote", "CreditedQuantity"),
        false => ("Invoice", "InvoicedQuantity"),
    };
    let line = |(index, item): (usize, &Item)| {
        format!(
            r#"
  <cac:{root}Line><cbc:ID>{}</cbc:ID><cbc:{quantity} unitCode="C62">{}</cbc:{quantity}>{}<cac:Item><cbc:Name>{}</cbc:Name>{}</cac:Item><cac:Price>{}</cac:Price></cac:{root}Line>"#,
            index + 1,
            item.quantity,
            money("LineExtensionAmount", item.net()),
            escape(&item.name),
            tax_category("ClassifiedTaxCategory", item.rate),
            money("PriceAmount", item.price),
        )
    };
    let subtotal = |tax: &Tax| {
        format!(
            "<cac:TaxSubtotal>{}{}{}</cac:TaxSubtotal>",
            money("TaxableAmount", tax.net),
            money("TaxAmount", tax.tax),
            tax_category("TaxCategory", tax.rate),
        )
    };
    let place = place(invoice);
    let code = place
        .code
        .map(|code| format!("<cbc:PostalZone>{code}</cbc:PostalZone>"));
    let [buyer, buyer_street, buyer_code, buyer_city, buyer_country] = customer(invoice);
    let number = escape(&invoice.number);
    let mut head = format!("<cbc:IssueDate>{}</cbc:IssueDate>", invoice.date);
    if let Some(due) = invoice.due {
        let _ = write!(head, "<cbc:DueDate>{due}</cbc:DueDate>");
    }
    let _ = write!(
        head,
        "<cbc:{root}TypeCode>{}</cbc:{root}TypeCode><cbc:Note>TEST</cbc:Note><cbc:DocumentCurrencyCode>{currency}</cbc:DocumentCurrencyCode><cbc:BuyerReference>TEST</cbc:BuyerReference>",
        type_code(invoice)
    );
    if let Some((from, through)) = invoice.period {
        let _ = write!(
            head,
            "
  <cac:InvoicePeriod><cbc:StartDate>{from}</cbc:StartDate><cbc:EndDate>{through}</cbc:EndDate></cac:InvoicePeriod>"
        );
    }
    if let Some((credited, date)) = &invoice.credited {
        let credited = escape(credited);
        let _ = write!(
            head,
            "
  <cac:BillingReference><cac:InvoiceDocumentReference><cbc:ID>{credited}</cbc:ID><cbc:IssueDate>{date}</cbc:IssueDate></cac:InvoiceDocumentReference></cac:BillingReference>"
        );
    }
    let payment = match invoice.credit {
        true => String::new(),
        false => format!(
            "
  <cac:PaymentMeans><cbc:PaymentMeansCode>58</cbc:PaymentMeansCode><cbc:PaymentID>{number}</cbc:PaymentID><cac:PayeeFinancialAccount><cbc:ID>{}</cbc:ID><cac:FinancialInstitutionBranch><cbc:ID>{}</cbc:ID></cac:FinancialInstitutionBranch></cac:PayeeFinancialAccount></cac:PaymentMeans>",
            supplier.iban, supplier.bic
        ),
    };
    let name = escape(&supplier.name);
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!-- BillCraft test invoice, copy {edition} -->
<{root} xmlns="urn:oasis:names:specification:ubl:schema:xsd:{root}-2" xmlns:cac="urn:oasis:names:specification:ubl:schema:xsd:CommonAggregateComponents-2" xmlns:cbc="urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2">
  <cbc:CustomizationID>urn:cen.eu:en16931:2017#compliant#urn:xeinkauf.de:kosit:xrechnung_3.0</cbc:CustomizationID>
  <cbc:ProfileID>urn:fdc:peppol.eu:2017:poacc:billing:01:1.0</cbc:ProfileID>
  <cbc:ID>{number}</cbc:ID>{head}
  <cac:AccountingSupplierParty><cac:Party><cac:PartyName><cbc:Name>{name}</cbc:Name></cac:PartyName><cac:PostalAddress><cbc:StreetName>{}</cbc:StreetName><cbc:CityName>{}</cbc:CityName>{}<cac:Country><cbc:IdentificationCode>{}</cbc:IdentificationCode></cac:Country></cac:PostalAddress><cac:PartyTaxScheme><cbc:CompanyID>{}</cbc:CompanyID><cac:TaxScheme><cbc:ID>VAT</cbc:ID></cac:TaxScheme></cac:PartyTaxScheme><cac:PartyLegalEntity><cbc:RegistrationName>{name}</cbc:RegistrationName></cac:PartyLegalEntity><cac:Contact><cbc:Telephone>{}</cbc:Telephone><cbc:ElectronicMail>billing@{}</cbc:ElectronicMail></cac:Contact></cac:Party></cac:AccountingSupplierParty>
  <cac:AccountingCustomerParty><cac:Party><cac:PostalAddress><cbc:StreetName>{buyer_street}</cbc:StreetName><cbc:CityName>{buyer_city}</cbc:CityName><cbc:PostalZone>{buyer_code}</cbc:PostalZone><cac:Country><cbc:IdentificationCode>{buyer_country}</cbc:IdentificationCode></cac:Country></cac:PostalAddress><cac:PartyLegalEntity><cbc:RegistrationName>{buyer}</cbc:RegistrationName></cac:PartyLegalEntity></cac:Party></cac:AccountingCustomerParty>{payment}
  <cac:TaxTotal>{}{}</cac:TaxTotal>
  <cac:LegalMonetaryTotal>{}{}{}{}</cac:LegalMonetaryTotal>{}
</{root}>
"#,
        place.street,
        place.city,
        code.unwrap_or_default(),
        place.country,
        supplier.vat_id,
        supplier.phone,
        supplier.domain,
        money("TaxAmount", vat(invoice)),
        invoice.taxes().iter().map(subtotal).collect::<String>(),
        money("LineExtensionAmount", invoice.net()),
        money("TaxExclusiveAmount", invoice.net()),
        money("TaxInclusiveAmount", invoice.total()),
        money("PayableAmount", invoice.total()),
        invoice
            .items
            .iter()
            .enumerate()
            .map(line)
            .collect::<String>(),
    )
}
