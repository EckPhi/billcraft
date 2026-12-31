//! BillCraft saves an address as text, and ERPs save its parts. Text is only taken apart if nothing
//! about it is unclear. Otherwise a person enters it in the ERP.
use crate::financial::contract::PostalAddress;
use regex::Regex;
use std::sync::LazyLock;

/// ISO code, code on old letters, and names in the languages that invoices here usually have.
const COUNTRIES: [(&str, &str, &[&str]); 33] = [
    ("AT", "a", &["österreich", "austria", "oesterreich"]),
    ("DE", "d", &["deutschland", "germany"]),
    ("CH", "", &["schweiz", "switzerland", "suisse", "svizzera"]),
    ("LI", "fl", &["liechtenstein"]),
    ("IT", "i", &["italien", "italy", "italia"]),
    ("FR", "f", &["frankreich", "france"]),
    ("BE", "b", &["belgien", "belgium", "belgique", "belgië"]),
    (
        "NL",
        "",
        &["niederlande", "netherlands", "the netherlands", "nederland"],
    ),
    ("LU", "l", &["luxemburg", "luxembourg"]),
    (
        "CZ",
        "",
        &[
            "tschechien",
            "czechia",
            "czech republic",
            "tschechische republik",
        ],
    ),
    ("SK", "", &["slowakei", "slovakia"]),
    ("HU", "h", &["ungarn", "hungary"]),
    ("SI", "slo", &["slowenien", "slovenia"]),
    ("HR", "", &["kroatien", "croatia"]),
    ("PL", "", &["polen", "poland", "polska"]),
    ("DK", "", &["dänemark", "denmark", "danmark"]),
    ("SE", "s", &["schweden", "sweden", "sverige"]),
    ("NO", "n", &["norwegen", "norway", "norge"]),
    ("FI", "fin", &["finnland", "finland", "suomi"]),
    ("IE", "irl", &["irland", "ireland"]),
    (
        "GB",
        "uk",
        &[
            "vereinigtes königreich",
            "united kingdom",
            "großbritannien",
            "great britain",
        ],
    ),
    ("ES", "e", &["spanien", "spain", "españa"]),
    ("PT", "p", &["portugal"]),
    ("GR", "", &["griechenland", "greece"]),
    ("RO", "", &["rumänien", "romania"]),
    ("BG", "", &["bulgarien", "bulgaria"]),
    ("EE", "", &["estland", "estonia"]),
    ("LV", "", &["lettland", "latvia"]),
    ("LT", "", &["litauen", "lithuania"]),
    ("CY", "", &["zypern", "cyprus"]),
    ("MT", "", &["malta"]),
    (
        "US",
        "",
        &[
            "usa",
            "vereinigte staaten",
            "united states",
            "united states of america",
        ],
    ),
    ("CN", "", &["china"]),
];

fn country(text: &str) -> Option<&'static str> {
    let text = text.trim_end_matches('.').to_lowercase();
    COUNTRIES
        .iter()
        .find(|(code, old, names)| {
            text == code.to_lowercase() || text == *old || names.contains(&text.as_str())
        })
        .map(|(code, ..)| *code)
}

/// One line, as BillCraft shows it.
pub(super) fn text(address: &PostalAddress) -> String {
    let town = format!("{} {}", address.postal_code.trim(), address.city.trim());
    let parts = [
        &address.street,
        &address.street2,
        &town,
        &address.region,
        &address.country,
    ];
    let parts = parts.into_iter().map(|part| super::plan::line(part));
    let parts: Vec<_> = parts.filter(|part| !part.is_empty()).collect();
    parts.join(", ")
}

/// The parts of an address, or `None` if it is not certain what they are. It has no region then,
/// because that could also be something else.
pub(super) fn parts(text: &str) -> Option<PostalAddress> {
    split(text).filter(|address| address.region.is_empty())
}

/// Text after the town counts as the region.
fn split(text: &str) -> Option<PostalAddress> {
    // A postal code with four or five digits, and the letters of the country before it.
    static TOWN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:([A-Za-z]{1,3})[-–])?(\d{4,5})\s+(\D+)$").expect("valid pattern")
    });
    let lines = text.split(['\n', '\r', ',', ';']).map(super::plan::line);
    let mut lines: Vec<String> = lines.filter(|line| !line.is_empty()).collect();
    let mut land = None;
    if let Some(found) = lines.last().and_then(|last| country(last)) {
        land = Some(found);
        lines.pop();
    }
    let mut town = lines.pop()?;
    let mut region = String::new();
    if !TOWN.is_match(&town) && lines.last().is_some_and(|line| TOWN.is_match(line)) {
        region = town;
        town = lines.pop()?;
    }
    let town = TOWN.captures(&town)?;
    let part = |at| town.get(at).map_or("", |found| found.as_str());
    if !part(1).is_empty() {
        let before = country(part(1))?;
        if land.is_some_and(|land| land != before) {
            return None;
        }
        land = Some(before);
    }
    // In the Netherlands, two letters belong to the postal code.
    let letters = part(3).split(' ').next().unwrap_or_default();
    if part(2).len() == 4 && letters.len() == 2 && letters.chars().all(|c| c.is_ascii_uppercase()) {
        return None;
    }
    if !(1..=2).contains(&lines.len()) || lines.iter().any(|line| TOWN.is_match(line)) {
        return None;
    }
    let mut lines = lines.into_iter();
    Some(PostalAddress {
        street: lines.next()?,
        street2: lines.next().unwrap_or_default(),
        postal_code: part(2).into(),
        city: part(3).into(),
        region,
        country: land.unwrap_or_default().into(),
    })
}

/// Whether both texts are the same address. A country or region that only one of them names is no
/// difference.
pub(super) fn same(a: &str, b: &str) -> bool {
    let words = |text: &str| {
        let text = text.to_lowercase();
        let text = text.replace("straße", "str").replace("strasse", "str");
        let words = text.split(|c: char| !c.is_alphanumeric());
        let words = words.filter(|word| !word.is_empty());
        words.map(str::to_owned).collect::<Vec<_>>()
    };
    let (Some(a), Some(b)) = (split(a), split(b)) else {
        let (mut a, mut b) = (words(a), words(b));
        a.sort_unstable();
        b.sort_unstable();
        return a == b;
    };
    let optional = |a: &str, b: &str| {
        let (a, b) = (words(a), words(b));
        a == b || a.is_empty() || b.is_empty()
    };
    let place = |address: &PostalAddress| {
        words(&text(&PostalAddress {
            country: String::new(),
            region: String::new(),
            ..address.clone()
        }))
    };
    place(&a) == place(&b) && optional(&a.region, &b.region) && optional(&a.country, &b.country)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clear_addresses_have_parts_and_unclear_ones_do_not() {
        for (written, expected) in [
            ("Hauptstraße 1, 4020 Linz", "Hauptstraße 1, 4020 Linz"),
            (
                "Hauptstraße 1\nStiege 2\nA-4020 Linz",
                "Hauptstraße 1, Stiege 2, 4020 Linz, AT",
            ),
            (
                "Am Ring 5, 10115 Berlin, Deutschland",
                "Am Ring 5, 10115 Berlin, DE",
            ),
            (
                "Bahnhofstr. 3, CH-8001 Zürich",
                "Bahnhofstr. 3, 8001 Zürich, CH",
            ),
        ] {
            let found = parts(written).unwrap_or_else(|| panic!("{written}"));
            assert_eq!(text(&found), expected);
            assert_eq!(parts(expected).as_ref(), Some(&found), "{written}");
            assert!(same(written, expected));
        }
        for unclear in [
            "",
            "Linz, Austria",
            "4020 Linz",
            "Hauptstraße 1 4020 Linz",
            "Damrak 1, 1012 LG Amsterdam",
            "A, B, C, 4020 Linz",
            "10 Downing Street, London SW1A 2AA, United Kingdom",
            "Hauptstraße 1, D-4020 Linz, Austria",
            "Hauptstraße 1, 4020 Linz, Upper Austria",
        ] {
            assert_eq!(parts(unclear), None, "{unclear}");
        }
    }

    #[test]
    fn only_a_real_difference_counts() {
        assert!(same(
            "Hauptstrasse 1\n4020 Linz",
            "Hauptstraße 1, 4020 Linz, AT"
        ));
        assert!(same("Linz, Austria", "Austria Linz"));
        let region = "Hauptstraße 1, 4020 Linz, Upper Austria, AT";
        assert!(same("Hauptstraße 1, 4020 Linz", region));
        assert!(!same("Hauptstraße 1, 4020 Linz, Tirol, AT", region));
        assert!(!same("Weg 12/3, 4020 Linz", "Weg 3/12, 4020 Linz"));
        assert!(!same(
            "Hauptstraße 1, 4020 Linz",
            "Hauptstraße 2, 4020 Linz"
        ));
        assert!(!same(
            "Hauptstraße 1, 4020 Linz, AT",
            "Hauptstraße 1, 4020 Linz, DE"
        ));
    }
}
