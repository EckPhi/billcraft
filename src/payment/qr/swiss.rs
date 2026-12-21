use super::{header_lines, valid_amount, valid_iban, valid_rf, PaymentDetails, Status};
use anyhow::{ensure, Result};

pub(super) fn parse(payload: &[u8]) -> Result<(PaymentDetails<'_>, bool), Status> {
    let mut header = header_lines(payload);
    if header.nth(1).is_some_and(|v| v != b"0200") || header.next().is_some_and(|v| v != b"1") {
        return Err(Status::Unsupported);
    }
    // EPD terminates the 31 payment lines. Keep decoding the payment
    // portion if the subsequent, non-payment bytes are malformed.
    let mut breaks = payload.iter().enumerate().filter(|(_, b)| **b == b'\n');
    let (first, _) = breaks.next().ok_or(Status::Invalid)?;
    let crlf = payload[..first].ends_with(b"\r");
    let (core, suffix) = match breaks.nth(29) {
        Some((end, _)) => {
            let prefix = &payload[..end];
            let has_cr = prefix.ends_with(b"\r");
            let core = prefix.strip_suffix(b"\r").unwrap_or(prefix);
            (core, Some((has_cr == crlf, &payload[end + 1..])))
        }
        None => (payload, None),
    };
    let text = std::str::from_utf8(core).map_err(|_| Status::Invalid)?;
    if !consistent_separators(core, crlf) {
        return Err(Status::Invalid);
    }
    let lines: Vec<_> = text.lines().collect();
    if lines.len() != 31 {
        return Err(Status::Invalid);
    }
    if lines[4] == "K" || lines[20] == "K" || (lines[19] == "EUR" && lines[27] == "QRR") {
        return Err(Status::Unsupported);
    }
    let payment = details(&lines)?;
    let bad_suffix = suffix.is_some_and(|(separator_matches, bytes)| {
        !separator_matches || !valid_suffix(bytes, crlf, lines[29].chars().count())
    });
    Ok((payment, bad_suffix))
}

fn consistent_separators(bytes: &[u8], crlf: bool) -> bool {
    bytes
        .windows(2)
        .filter(|pair| pair[1] == b'\n')
        .all(|pair| (pair[0] == b'\r') == crlf)
}

fn valid_characters(line: &str) -> bool {
    line.chars()
        .all(|c| matches!(c, ' '..='~' | '\u{00a0}'..='\u{017f}' | 'Ș'..='ț' | '€'))
}

fn valid_suffix(bytes: &[u8], crlf: bool, message_len: usize) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    if text.is_empty() || text.ends_with('\n') || !consistent_separators(bytes, crlf) {
        return false;
    }
    let mut lines = text.lines();
    let billing = lines.next().unwrap_or_default();
    valid_characters(billing)
        && message_len + billing.chars().count() <= 140
        && lines
            .enumerate()
            .all(|(index, line)| index < 2 && valid_characters(line) && line.chars().count() <= 100)
}

fn details<'a>(lines: &[&'a str]) -> Result<PaymentDetails<'a>, Status> {
    ensure_layout(lines).map_err(|_| Status::Invalid)?;
    let amount = lines[18];
    if amount == "0.00"
        && [
            "NICHT ZUR ZAHLUNG VERWENDEN",
            "NE PAS UTILISER POUR LE PAIEMENT",
            "NON UTILIZZARE PER IL PAGAMENTO",
            "DO NOT USE FOR PAYMENT",
            "BETG DUVRAR PER IL PAJAMENT",
        ]
        .contains(&lines[29])
    {
        return Err(Status::Notification);
    }
    if !amount.is_empty() && !valid_amount(amount, true) {
        return Err(Status::Invalid);
    }
    Ok(PaymentDetails {
        bic: None,
        payee: lines[5],
        iban: lines[3],
        currency: lines[19],
        amount: Some(amount),
        reference: Some(lines[28]),
        remittance: Some(lines[29]),
    })
}

fn ensure_layout(lines: &[&str]) -> Result<()> {
    ensure!(
        lines[30] == "EPD"
            && lines[11..18].iter().all(|s| s.is_empty())
            && lines.iter().all(|line| valid_characters(line))
            && lines[29].chars().count() <= 140,
        "Invalid Swiss QR-bill layout"
    );
    ensure!(
        valid_address(&lines[4..11])
            && (lines[20..27].iter().all(|s| s.is_empty()) || valid_address(&lines[20..27])),
        "Invalid Swiss address"
    );
    let iban = lines[3];
    ensure!(
        iban.len() == 21
            && (iban.starts_with("CH") || iban.starts_with("LI"))
            && iban.as_bytes()[4..9].iter().all(u8::is_ascii_digit)
            && valid_iban(iban),
        "Invalid Swiss IBAN"
    );
    let qr_iban = matches!(&iban[4..6], "30" | "31");
    let reference = lines[28];
    ensure!(matches!(lines[19], "CHF" | "EUR"), "Invalid Swiss currency");
    ensure!(
        match lines[27] {
            "QRR" => qr_iban && lines[19] == "CHF" && valid_qrr(reference),
            "SCOR" => !qr_iban && valid_rf(reference),
            "NON" => !qr_iban && reference.is_empty(),
            _ => false,
        },
        "Invalid Swiss reference"
    );
    Ok(())
}

fn valid_address(address: &[&str]) -> bool {
    address[0] == "S"
        && [1, 4, 5].into_iter().all(|i| !address[i].trim().is_empty())
        && address[1..6]
            .iter()
            .zip([70, 70, 16, 16, 35])
            .all(|(value, max)| value.chars().count() <= max)
        && address[6].len() == 2
        && address[6].bytes().all(|b| b.is_ascii_uppercase())
}

fn valid_qrr(value: &str) -> bool {
    const TABLE: [usize; 10] = [0, 9, 4, 6, 8, 2, 7, 1, 3, 5];
    value.len() == 27
        && value.bytes().all(|b| b.is_ascii_digit())
        && value.bytes().any(|b| b != b'0')
        && value.bytes().fold(0, |carry, digit| {
            TABLE[(carry + usize::from(digit - b'0')) % 10]
        }) == 0
}
