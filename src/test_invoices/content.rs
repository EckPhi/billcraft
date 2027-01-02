//! Random invoices with known values. The suppliers, their bank codes and VAT IDs are made up.
use chrono::{Datelike, Days, Months, NaiveDate};
use serde_json::{json, Value};

/// SplitMix64. The same seed always gives the same invoice.
pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn of(text: &str) -> Self {
        // FNV-1a
        let seed = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
        });
        Self(seed)
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^ (mixed >> 31)
    }

    /// From `low` to `high`, both included.
    pub fn between(&mut self, low: i64, high: i64) -> i64 {
        low + (self.next() % (high - low + 1) as u64) as i64
    }

    pub fn one_in(&mut self, count: u64) -> bool {
        self.next().is_multiple_of(count)
    }

    pub fn pick<'a, T>(&mut self, list: &'a [T]) -> &'a T {
        &list[(self.next() % list.len() as u64) as usize]
    }

    fn digits(&mut self, count: usize) -> String {
        (0..count)
            .map(|_| char::from(b'0' + (self.next() % 10) as u8))
            .collect()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Language {
    German,
    English,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Layout {
    /// A letter with an address window and the bank details at the bottom.
    Letter,
    /// A colored band, and values below their labels.
    Band,
    /// A bill with a large total and hardly any table.
    Bill,
    /// Few lines and much space, like the invoices of online services.
    Plain,
    /// Labels that BillCraft does not know, so a person has to show it the values once.
    Unusual,
}

impl Layout {
    pub const ALL: [Self; 5] = [
        Self::Letter,
        Self::Band,
        Self::Bill,
        Self::Plain,
        Self::Unusual,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Letter => "letter",
            Self::Band => "band",
            Self::Bill => "bill",
            Self::Plain => "plain",
            Self::Unusual => "unusual",
        }
    }
}

/// What a supplier sells: names and prices in cents.
struct Product {
    german: &'static str,
    english: &'static str,
    price: (i64, i64),
    /// With the reduced VAT rate.
    reduced: bool,
}

const fn product(german: &'static str, english: &'static str, low: i64, high: i64) -> Product {
    Product {
        german,
        english,
        price: (low, high),
        reduced: false,
    }
}

const fn reduced(german: &'static str, english: &'static str, low: i64, high: i64) -> Product {
    Product {
        reduced: true,
        ..product(german, english, low, high)
    }
}

pub struct Trade {
    german: &'static str,
    english: &'static str,
    /// Its invoices name the month they are for.
    monthly: bool,
    products: &'static [Product],
}

const TRADES: &[Trade] = &[
    Trade {
        german: "Stromwerk",
        english: "Power",
        monthly: true,
        products: &[
            product("Energieverbrauch", "Energy used", 4_000, 24_000),
            product("Netznutzung", "Grid fee", 1_500, 6_000),
            product("Grundgebühr", "Standing charge", 300, 1_200),
        ],
    },
    Trade {
        german: "Fernnetz",
        english: "Telecom",
        monthly: true,
        products: &[
            product("Internetanschluss 250", "Broadband 250", 2_900, 5_900),
            product("Mobiltarif Business M", "Mobile plan M", 1_400, 3_500),
            product("Miete Router", "Router rental", 200, 600),
        ],
    },
    Trade {
        german: "Hosting",
        english: "Cloud",
        monthly: true,
        products: &[
            product("Virtueller Server", "Virtual server", 900, 8_000),
            product("Speicherplatz 500 GB", "Storage 500 GB", 500, 2_500),
            product("Domain und Zertifikat", "Domain and certificate", 100, 900),
        ],
    },
    Trade {
        german: "Gebäudereinigung",
        english: "Cleaning",
        monthly: true,
        products: &[
            product("Stiegenhausreinigung", "Stairwell cleaning", 6_000, 28_000),
            product("Fensterreinigung", "Window cleaning", 4_000, 16_000),
            product("Winterdienst", "Snow clearing", 3_000, 19_000),
        ],
    },
    Trade {
        german: "Installationen",
        english: "Plumbing",
        monthly: false,
        products: &[
            product("Arbeitszeit Monteur", "Labour", 6_800, 9_800),
            product("Anfahrt", "Call-out charge", 3_500, 6_500),
            product("Dichtungssatz", "Seal kit", 390, 2_900),
            product("Thermostatventil", "Thermostatic valve", 2_400, 7_900),
        ],
    },
    Trade {
        german: "Bürobedarf",
        english: "Office Supplies",
        monthly: false,
        products: &[
            product("Kopierpapier A4", "Copy paper A4", 390, 690),
            product("Toner schwarz", "Black toner", 5_900, 12_900),
            product("Ordner, 10 Stück", "Lever arch files", 1_900, 3_400),
            product("Schreibtischlampe", "Desk lamp", 2_900, 8_900),
        ],
    },
    Trade {
        german: "Buchhandlung",
        english: "Books",
        monthly: false,
        products: &[
            reduced("Fachbuch Mietrecht", "Handbook of tenancy", 3_900, 9_800),
            reduced("Kommentar Steuerrecht", "Tax law annotated", 6_900, 18_900),
            product("Notizbuch", "Notebook", 690, 1_990),
        ],
    },
    Trade {
        german: "Tischlerei",
        english: "Joinery",
        monthly: false,
        products: &[
            product("Innentür Eiche", "Oak door", 28_000, 64_000),
            product("Montage", "Fitting", 6_400, 8_900),
            product("Beschläge", "Hardware", 1_200, 5_400),
        ],
    },
];

const GERMAN_PLACES: &[&str] = &[
    "Lindenfurt",
    "Moosgrund",
    "Haselried",
    "Tannbrück",
    "Wiesenau",
    "Erlenberg",
    "Kiesbach",
    "Ahornfeld",
    "Birkstetten",
    "Rabenmühl",
    "Quellenthal",
    "Fuchsleiten",
];
const ENGLISH_PLACES: &[&str] = &[
    "Ashmere",
    "Brindleford",
    "Coldharrow",
    "Dunwick Vale",
    "Elmstead Bay",
    "Fernley Cross",
    "Glenrowan",
    "Hartsmoor",
    "Kingsmarsh",
    "Larkhollow",
    "Millbeck Green",
    "Otterby",
];
const GERMAN_STREETS: &[&str] = &["Hauptstraße", "Bahnhofstraße", "Mühlweg", "Gartengasse"];
const ENGLISH_STREETS: &[&str] = &["High Street", "Station Road", "Mill Lane", "Harbour View"];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Country {
    Austria,
    Germany,
    Ireland,
    Britain,
}

impl Country {
    /// The usual and the reduced VAT rate.
    fn rates(self) -> (i64, i64) {
        match self {
            Self::Austria => (20, 10),
            Self::Germany => (19, 7),
            Self::Ireland => (23, 9),
            Self::Britain => (20, 0),
        }
    }

    pub fn currency(self) -> &'static str {
        match self {
            Self::Britain => "GBP",
            _ => "EUR",
        }
    }
}

#[derive(Clone)]
pub struct Supplier {
    trade: &'static Trade,
    pub language: Language,
    pub country: Country,
    pub name: String,
    pub street: String,
    pub town: String,
    pub domain: String,
    pub phone: String,
    pub vat_id: String,
    pub iban: String,
    pub bic: String,
    pub layout: Layout,
    /// How it writes its invoice numbers.
    numbers: u64,
    color: usize,
}

impl Supplier {
    pub fn random(random: &mut Random, language: Language, monthly: bool) -> Self {
        let trades: Vec<_> = TRADES
            .iter()
            .filter(|trade| trade.monthly || !monthly)
            .collect();
        let trade = *random.pick(&trades);
        let place = *random.pick(match language {
            Language::German => GERMAN_PLACES,
            Language::English => ENGLISH_PLACES,
        });
        Self::of(trade, place, language)
    }

    /// The same trade in the same place is always the same supplier, with the same bank account.
    fn of(trade: &'static Trade, place: &str, language: Language) -> Self {
        // The name says TEST, so the vendor is easy to recognize in every list.
        let name = match language {
            Language::German => format!("{} {place} TEST GmbH", trade.german),
            Language::English => format!("{place} {} TEST Ltd", trade.english),
        };
        let mut random = Random::of(&name);
        let country = *random.pick(match language {
            Language::German => &[Country::Austria, Country::Germany],
            Language::English => &[Country::Ireland, Country::Britain],
        });
        let number = random.between(1, 98);
        let street = match language {
            Language::German => format!("{} {number}", random.pick(GERMAN_STREETS)),
            Language::English => format!("{number} {}", random.pick(ENGLISH_STREETS)),
        };
        // No bank has the code 0 or TEST.
        let (town, phone, vat_id, account, bic) = match country {
            Country::Austria => (
                format!("{} {place}", random.between(1_000, 9_999)),
                format!("+43 0000 {}", random.digits(6)),
                format!("ATU00{}", random.digits(6)),
                ("AT", format!("00000{}", random.digits(11))),
                "TESTAT00XXX",
            ),
            Country::Germany => (
                format!("{} {place}", random.between(10_000, 99_999)),
                format!("+49 0000 {}", random.digits(6)),
                format!("DE000{}", random.digits(6)),
                ("DE", format!("00000000{}", random.digits(10))),
                "TESTDE00XXX",
            ),
            Country::Ireland => (
                format!("{place}, Ireland"),
                format!("+353 000 {}", random.digits(6)),
                format!("IE00{}T", random.digits(5)),
                ("IE", format!("TEST000000{}", random.digits(8))),
                "TESTIE00XXX",
            ),
            Country::Britain => (
                format!("{place} ZZ{} 0ZZ", random.between(1, 9)),
                format!("+44 0000 {}", random.digits(6)),
                format!("GB000{}", random.digits(6)),
                ("GB", format!("TEST000000{}", random.digits(8))),
                "TESTGB00XXX",
            ),
        };
        Self {
            trade,
            language,
            country,
            domain: format!("{}.example", slug(&name)),
            name,
            street,
            town,
            phone,
            vat_id,
            iban: iban(account.0, &account.1),
            bic: bic.into(),
            layout: *random.pick(&Layout::ALL),
            numbers: random.next(),
            color: random.next() as usize,
        }
    }

    pub fn color(&self) -> (u8, u8, u8) {
        const COLORS: [(u8, u8, u8); 5] = [
            (28, 78, 128),
            (150, 52, 40),
            (38, 104, 72),
            (92, 58, 130),
            (60, 66, 76),
        ];
        COLORS[self.color % COLORS.len()]
    }

    /// The number of its invoice with this count in a year.
    fn number(&self, year: i32, count: i64, credit: bool) -> String {
        match (self.numbers % 4, credit, self.language) {
            (0, false, Language::German) => format!("RE-{year}-{count:05}"),
            (0, false, Language::English) => format!("INV-{year}-{count:05}"),
            (0, true, Language::German) => format!("GS-{year}-{count:05}"),
            (0, true, Language::English) => format!("CN-{year}-{count:05}"),
            (1, ..) => format!("{year}/{count:04}"),
            (2, false, _) => format!("R{}{count:05}", year % 100),
            (2, true, _) => format!("G{}{count:05}", year % 100),
            _ => format!("{}{:03}{count:05}", year % 100, self.numbers % 900 + 100),
        }
    }
}

fn slug(name: &str) -> String {
    let name = name.to_lowercase();
    let mut slug = String::new();
    for letter in name.trim_end_matches([' ']).chars() {
        match letter {
            'ä' => slug.push_str("ae"),
            'ö' => slug.push_str("oe"),
            'ü' => slug.push_str("ue"),
            'ß' => slug.push_str("ss"),
            ' ' => slug.push('-'),
            other => slug.push(other),
        }
    }
    slug
}

/// Adds the check digits, so that the IBAN looks valid.
fn iban(country: &str, account: &str) -> String {
    let rest = format!("{account}{country}00")
        .bytes()
        .fold(0_u32, |rest, byte| match byte {
            b'0'..=b'9' => (rest * 10 + u32::from(byte - b'0')) % 97,
            letter => (rest * 100 + u32::from(letter - b'A') + 10) % 97,
        });
    format!("{country}{:02}{account}", 98 - rest)
}

#[derive(Clone)]
pub struct Item {
    pub name: String,
    pub quantity: i64,
    /// In cents, without VAT.
    pub price: i64,
    pub rate: i64,
}

impl Item {
    pub fn net(&self) -> i64 {
        self.quantity * self.price
    }
}

/// The VAT of all items with the same rate.
pub struct Tax {
    pub rate: i64,
    pub net: i64,
    pub tax: i64,
}

#[derive(Clone)]
pub struct Invoice {
    pub supplier: Supplier,
    pub credit: bool,
    pub number: String,
    pub date: NaiveDate,
    /// Missing on credit notes and if the supplier collects the money.
    pub due: Option<NaiveDate>,
    pub period: Option<(NaiveDate, NaiveDate)>,
    pub items: Vec<Item>,
    /// The number and date of the invoice that a credit note belongs to.
    pub credited: Option<(String, NaiveDate)>,
    /// Some suppliers print the amounts of a credit note with a minus.
    pub negative: bool,
}

impl Invoice {
    pub fn taxes(&self) -> Vec<Tax> {
        let mut taxes: Vec<Tax> = Vec::new();
        for item in &self.items {
            match taxes.iter_mut().find(|tax| tax.rate == item.rate) {
                Some(tax) => tax.net += item.net(),
                None => taxes.push(Tax {
                    rate: item.rate,
                    net: item.net(),
                    tax: 0,
                }),
            }
        }
        taxes.sort_by_key(|tax| std::cmp::Reverse(tax.rate));
        for tax in &mut taxes {
            tax.tax = (tax.net * tax.rate + 50) / 100;
        }
        taxes
    }

    pub fn net(&self) -> i64 {
        self.items.iter().map(Item::net).sum()
    }

    pub fn total(&self) -> i64 {
        self.net() + self.taxes().iter().map(|tax| tax.tax).sum::<i64>()
    }

    /// For the printed amounts.
    pub fn sign(&self) -> i64 {
        match self.negative {
            true => -1,
            false => 1,
        }
    }

    /// What a reader has to find, with the names of the fields in BillCraft.
    pub fn expected(&self) -> Value {
        let supplier = &self.supplier;
        let amount = |cents: i64| decimal(self.sign() * cents);
        let mut known = json!({
            "type": if self.credit { "credit_note" } else { "invoice" },
            "vendor": supplier.name,
            "invoice_id": self.number,
            "date": self.date,
            "amount": amount(self.total()),
            "currency": supplier.country.currency(),
            "subtotal": amount(self.net()),
        });
        if let Some(due) = self.due {
            known["due_date"] = json!(due);
        }
        if let Some((from, through)) = self.period {
            known["service_start"] = json!(from);
            known["service_end"] = json!(through);
        }
        if let Some((number, _)) = &self.credited {
            known["credited_invoice"] = json!(number);
        }
        if !self.credit {
            known["iban"] = json!(supplier.iban);
        }
        known
    }
}

/// Cents as a decimal number with a dot.
pub fn decimal(cents: i64) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    format!("{sign}{}.{:02}", cents.abs() / 100, cents.abs() % 100)
}

fn month_before(date: NaiveDate) -> (NaiveDate, NaiveDate) {
    let first = date.with_day(1).expect("every month has a first day");
    let from = first - Months::new(1);
    (from, first - Days::new(1))
}

fn due(random: &mut Random, date: NaiveDate) -> Option<NaiveDate> {
    let days = *random.pick(&[0, 10, 14, 30]);
    (days > 0).then(|| date + Days::new(days))
}

/// An invoice with one to four items, from the last twelve months.
pub fn single(random: &mut Random, language: Language, today: NaiveDate, credit: bool) -> Invoice {
    let supplier = Supplier::random(random, language, false);
    let date = today - Days::new(random.between(0, 360) as u64);
    let (usual, reduced) = supplier.country.rates();
    let products = supplier.trade.products;
    let count = if credit {
        1
    } else {
        random.between(1, products.len() as i64)
    };
    let first = random.between(0, products.len() as i64 - 1);
    let items = (0..count)
        .map(|index| {
            let product = &products[((first + index) % products.len() as i64) as usize];
            Item {
                name: name(product, language),
                quantity: match supplier.trade.monthly {
                    true => 1,
                    false => random.between(1, 6),
                },
                price: random.between(product.price.0, product.price.1),
                rate: if product.reduced { reduced } else { usual },
            }
        })
        .collect();
    let count = random.between(20, 9_000);
    let credited = credit.then(|| {
        let date = date - Days::new(random.between(5, 60) as u64);
        (supplier.number(date.year(), count - 11, false), date)
    });
    Invoice {
        number: supplier.number(date.year(), count, credit),
        credit,
        date,
        due: due(random, date).filter(|_| !credit),
        period: (supplier.trade.monthly && !credit).then(|| month_before(date)),
        items,
        credited,
        negative: credit && supplier.numbers & 16 != 0,
        supplier,
    }
}

fn name(product: &Product, language: Language) -> String {
    match language {
        Language::German => product.german.into(),
        Language::English => product.english.into(),
    }
}

/// What is unusual in a monthly series.
#[derive(Clone, Copy, Debug, Default)]
pub struct Oddities {
    /// The newest invoice is overdue and does not arrive.
    pub missing: bool,
    /// The newest invoice that arrives costs much more than the others.
    pub expensive: bool,
}

/// A missing invoice is at least this late.
const LATE_DAYS: i64 = 14;

/// One invoice a month from the same supplier, the oldest first.
pub fn series(
    random: &mut Random,
    supplier: Supplier,
    today: NaiveDate,
    months: u32,
    odd: Oddities,
) -> Vec<Invoice> {
    let day = random.between(1, 20) as u32;
    let this_month = today.with_day(day).expect("every month has this day");
    let newest = if this_month <= today {
        this_month
    } else {
        this_month - Months::new(1)
    };
    let skipped = match odd.missing {
        false => 0,
        true if (today - newest).num_days() < LATE_DAYS => 2,
        true => 1,
    };
    let (usual, reduced) = supplier.country.rates();
    let basis: Vec<_> = supplier
        .trade
        .products
        .iter()
        .map(|product| Item {
            name: name(product, supplier.language),
            quantity: 1,
            price: random.between(product.price.0, product.price.1),
            rate: if product.reduced { reduced } else { usual },
        })
        .collect();
    let due_days = *random.pick(&[10, 14, 30]);
    let start = random.between(20, 4_000);
    (0..months)
        .map(|index| {
            let date = newest - Months::new(skipped + months - 1 - index);
            let mut items = basis.clone();
            for item in &mut items {
                // Prices change a little from month to month.
                item.price = item.price * random.between(96, 104) / 100;
                if odd.expensive && index + 1 == months {
                    item.price = item.price * 5 / 2;
                }
            }
            Invoice {
                number: supplier.number(
                    date.year(),
                    start + i64::from(index) * 37 + random.between(0, 30),
                    false,
                ),
                credit: false,
                date,
                due: Some(date + Days::new(due_days)),
                period: supplier.trade.monthly.then(|| month_before(date)),
                items,
                credited: None,
                negative: false,
                supplier: supplier.clone(),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    #[test]
    fn suppliers_are_stable_and_have_valid_looking_ibans() {
        for language in [Language::German, Language::English] {
            for seed in 0..60 {
                let supplier = Supplier::random(&mut Random::new(seed), language, false);
                let again = Supplier::random(&mut Random::new(seed), language, false);
                assert_eq!(supplier.iban, again.iban);
                assert!(supplier.name.contains(" TEST "), "{}", supplier.name);
                let read = crate::payment::normalize("iban", &supplier.iban);
                assert_eq!(read.as_deref(), Some(&*supplier.iban));
                assert!(supplier.domain.is_ascii(), "{}", supplier.domain);
            }
        }
    }

    #[test]
    fn totals_add_up_for_each_rate() {
        let mut random = Random::new(3);
        let mut invoice = single(&mut random, Language::German, day("2026-12-31"), false);
        let item = |price, rate| Item {
            name: "x".into(),
            quantity: 3,
            price,
            rate,
        };
        invoice.items = vec![item(1_005, 20), item(333, 10), item(100, 20)];
        let taxes = invoice.taxes();
        assert_eq!(
            (taxes[0].rate, taxes[0].net, taxes[0].tax),
            (20, 3_315, 663)
        );
        assert_eq!((taxes[1].rate, taxes[1].net, taxes[1].tax), (10, 999, 100));
        assert_eq!(invoice.total(), 3_315 + 999 + 663 + 100);
        assert_eq!(decimal(-1_205), "-12.05");
    }

    #[test]
    fn a_series_is_monthly_and_the_missing_invoice_is_late() {
        for seed in 0..200 {
            let mut random = Random::new(seed);
            let supplier = Supplier::random(&mut random, Language::German, true);
            let today = day("2026-01-01") + Days::new(seed * 3);
            for missing in [false, true] {
                let odd = Oddities {
                    missing,
                    expensive: true,
                };
                let list = series(&mut random, supplier.clone(), today, 8, odd);
                assert_eq!(list.len(), 8);
                for pair in list.windows(2) {
                    assert_eq!(pair[0].date + Months::new(1), pair[1].date);
                    assert_ne!(pair[0].number, pair[1].number);
                }
                let next = list[7].date + Months::new(1);
                if missing {
                    assert!((today - next).num_days() >= LATE_DAYS, "{today} {next}");
                } else {
                    assert!(list[7].date <= today && next > today);
                }
                assert!(list[7].total() > list[6].total() * 2);
                assert!(list[6].total() < list[5].total() * 12 / 10);
            }
        }
    }
}
