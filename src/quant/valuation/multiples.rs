//! What a company is worth next to others: the multiples of listed companies
//! and of past deals, the football field that sums the methods up, and a group
//! taken apart.

use super::super::math;
use super::dcf::upside;
use super::tool::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const COMPANIES: &[Field] = &[
    text("name", "Company"),
    amount("market_cap", "Market value"),
    money("net_debt", "Net debt"),
    money("revenue", "Revenue"),
    money("ebitda", "EBITDA"),
    money("ebit", "EBIT"),
    money("net_income", "Net income"),
    money("book_value", "Book value"),
];

const DEALS: &[Field] = &[
    text("name", "Deal"),
    whole("year", "Year", 0.0, 3000.0),
    amount("value", "Enterprise value paid"),
    money("revenue", "Revenue"),
    money("ebitda", "EBITDA"),
    money("ebit", "EBIT"),
    rate("premium", "Premium over the market price", -0.99, 10.0).optional(),
];

const RANGES: &[Field] = &[
    text("name", "Method"),
    money("low", "Low"),
    money("middle", "Middle").optional(),
    money("high", "High"),
    number("weight", "Weight", 0.0, 1_000.0).blank(1.0),
];

const PARTS: &[Field] = &[
    text("name", "Business"),
    money("metric", "Profit or revenue"),
    number("low", "Multiple, low", 0.0, 1_000.0),
    number("middle", "Multiple, middle", 0.0, 1_000.0),
    number("high", "Multiple, high", 0.0, 1_000.0),
    rate("owned", "Share owned", 0.0, 1.0).blank(1.0),
];

const TARGET: [Field; 3] = [
    money("net_debt", "Net debt"),
    count("shares", "Shares, diluted"),
    amount("price", "Share price today").optional(),
];

/// The three values a share gets, and the table of multiples behind them.
fn multiple_outputs() -> Vec<Value> {
    vec![
        out::told(
            "value_per_share.middle",
            "Value of a share, middle",
            "money",
            "The middle of what the different multiples give.",
        ),
        out::told(
            "value_per_share.low",
            "Value of a share, low",
            "money",
            "The same at the lower quarter of each multiple.",
        ),
        out::told(
            "value_per_share.high",
            "Value of a share, high",
            "money",
            "The same at the upper quarter of each multiple.",
        ),
        out::told("upside", "Above the price today", "rate", "The middle value against the share price."),
        out::bars("multiples", "Value of a share by each multiple", "multiple", "value_middle", "money"),
        out::table(
            "multiples",
            "Multiples and what they give for a share",
            &[
                ("multiple", "Multiple", "text"),
                ("own_figure", "This company's figure", "money"),
                ("used", "Used", "integer"),
                ("left_out", "Left out", "integer"),
                ("lowest", "Lowest", "number"),
                ("lower_quarter", "Lower quarter", "number"),
                ("median", "Middle", "number"),
                ("mean", "Average", "number"),
                ("upper_quarter", "Upper quarter", "number"),
                ("highest", "Highest", "number"),
                ("value_low", "Value, low", "money"),
                ("value_middle", "Value, middle", "money"),
                ("value_high", "Value, high", "money"),
                ("business_middle", "Value of the business, middle", "money"),
            ],
        ),
    ]
}

pub const TOOLS: &[Tool] = &[
    Tool {
        name: "comparables",
        label: "Trading comparables",
        group: "Relative value",
        about: "Prices the company as the market prices similar ones: their middle multiples of sales, profit and book value applied to its own.",
        source: "Rosenbaum and Pearl, Investment Banking; quartiles between neighbours in proportion",
        fields: &[
            table("companies", "Similar companies", 1, 200, COMPANIES),
            money("revenue", "Revenue"),
            money("ebitda", "EBITDA").about("Profit before interest, tax, depreciation and amortisation: roughly the cash the business makes."),
            money("ebit", "EBIT").about("Operating profit: before interest and tax."),
            money("net_income", "Net income"),
            money("book_value", "Book value"),
            TARGET[0],
            TARGET[1],
            TARGET[2],
        ],
        outputs: || {
            let mut all = multiple_outputs();
            all.push(out::table("companies", "The companies", &[
                ("name", "Company", "text"), ("enterprise_value", "Value with debt", "money"),
                ("ev_to_revenue", "To revenue", "number"), ("ev_to_ebitda", "To EBITDA", "number"),
                ("ev_to_ebit", "To EBIT", "number"), ("price_to_earnings", "Price to earnings", "number"),
                ("price_to_book", "Price to book value", "number"),
            ]));
            all
        },
        defaults: || json!(Comparables::default()),
        run: |v, n| comparables(parse(v)?, n),
    },
    Tool {
        name: "precedents",
        label: "Precedent deals",
        group: "Relative value",
        about: "Prices the company by what buyers paid for similar ones, and by the premium they paid over the market price.",
        source: "Rosenbaum and Pearl, Investment Banking",
        fields: &[
            table("deals", "Past deals", 1, 200, DEALS),
            whole("since", "Only deals from this year on", 0.0, 3000.0),
            money("revenue", "Revenue"),
            money("ebitda", "EBITDA").about("Profit before interest, tax, depreciation and amortisation: roughly the cash the business makes."),
            money("ebit", "EBIT").about("Operating profit: before interest and tax."),
            TARGET[0],
            TARGET[1],
            TARGET[2].called("Share price before any rumour"),
        ],
        outputs: || {
            let mut all = multiple_outputs();
            all.push(out::table("by_premium", "Offer at the premiums of past deals", &[("case", "Premium", "text"), ("premium", "Over the price", "rate"), ("value", "Value of a share", "money")]));
            all.push(out::table("deals", "The deals", &[
                ("name", "Deal", "text"), ("year", "Year", "integer"), ("enterprise_value", "Paid, with debt", "money"),
                ("ev_to_revenue", "To revenue", "number"),
                ("ev_to_ebitda", "To EBITDA", "number"), ("ev_to_ebit", "To EBIT", "number"),
                ("premium", "Premium", "rate"),
            ]));
            all
        },
        defaults: || json!(Precedents::default()),
        run: |v, n| precedents(parse(v)?, n),
    },
    Tool {
        name: "football_field",
        label: "Football field",
        group: "Relative value",
        about: "Puts the ranges of all methods on one scale, with their weighted middle and the stretch they agree on.",
        source: "Rosenbaum and Pearl, Investment Banking",
        fields: &[table("methods", "Methods", 1, 50, RANGES), TARGET[2]],
        outputs: || {
            vec![
                out::told("weighted.middle", "Value of a share, weighted", "money", "The middles of all methods, each by its weight."),
                out::one("weighted.low", "Low end, weighted", "money"),
                out::one("weighted.high", "High end, weighted", "money"),
                out::told("agreed.low", "All methods agree from", "money", "The highest of the lows: below it at least one method says it is worth more."),
                out::told("agreed.high", "All methods agree up to", "money", "The lowest of the highs."),
                out::told("upside", "Above the price today", "rate", "The weighted middle against the share price."),
                out::one("price", "Share price", "money"),
                out::one("methods_above_price", "Methods whose middle is above the price", "integer"),
                out::table("methods", "The methods", &[("name", "Method", "text"), ("low", "Low", "money"), ("middle", "Middle", "money"), ("high", "High", "money"), ("weight", "Weight", "number")]),
                out::bars("methods", "Middle of each method", "name", "middle", "money"),
                out::one("lowest", "Lowest of all", "money"),
                out::one("highest", "Highest of all", "money"),
            ]
        },
        defaults: || json!(Methods::default()),
        run: |v, n| football(parse(v)?, n),
    },
    Tool {
        name: "sum_of_parts",
        label: "Sum of the parts",
        group: "Relative value",
        about: "Values each business of a group on its own multiple, then takes off head office, debt and a discount for being a group.",
        source: "Koller, Goedhart and Wessels, Valuation (valuation by parts)",
        fields: &[
            table("parts", "Businesses", 1, 50, PARTS),
            amount("head_office", "Head office costs a year"),
            number("head_office_multiple", "Multiple put on them", 0.0, 100.0),
            money("other_assets", "Other assets"),
            TARGET[0],
            rate("discount", "Discount for being a group", 0.0, 1.0),
            TARGET[1],
            TARGET[2],
        ],
        outputs: || {
            vec![
                out::told("value_per_share", "Value of a share", "money", "At the middle multiple of each business."),
                out::told("upside", "Above the price today", "rate", "That value against the share price."),
                out::table("cases", "From the businesses to a share", &[
                    ("case", "Multiples", "text"), ("businesses", "Businesses", "money"),
                    ("head_office", "Head office", "money"), ("enterprise_value", "Value of the group", "money"),
                    ("other_assets", "Other assets", "money"), ("net_debt", "Net debt", "money"),
                    ("group_discount", "Discount for being a group", "money"),
                    ("equity_value", "Value of the shares", "money"), ("per_share", "Value of a share", "money"),
                ]),
                out::bars("parts", "Share of each business", "name", "share_of_total", "rate"),
                out::table("parts", "The businesses", &[
                    ("name", "Business", "text"), ("metric", "Profit or revenue", "money"), ("owned", "Owned", "rate"),
                    ("low", "Value, low", "money"), ("middle", "Value, middle", "money"),
                    ("high", "Value, high", "money"),
                ]),
            ]
        },
        defaults: || json!(Parts::default()),
        run: |v, n| parts(parse(v)?, n),
    },
];

/// A multiple means something only of a figure above 0.
fn multiple(value: f64, of: f64) -> Option<f64> {
    (of > 0.0 && value > 0.0).then(|| value / of)
}

struct Target {
    net_debt: f64,
    shares: f64,
    price: Option<f64>,
}

impl Target {
    /// What the quartiles of a multiple make of the company's own figure.
    fn implied(&self, name: &str, enterprise: bool, own: f64, seen: &[Option<f64>], notes: &mut Notes) -> Value {
        let used: Vec<f64> = seen.iter().flatten().copied().collect();
        let left_out = seen.len() - used.len();
        let mut out = json!({"multiple": name, "used": used.len(), "left_out": left_out, "own_figure": own});
        notes.when(left_out > 0, "Multiples of a figure that is not above 0 mean nothing and are left out.");
        if used.is_empty() {
            return out;
        }
        let q = |p| math::quantile(&used, p);
        for (k, x) in [
            ("lowest", q(0.0)),
            ("lower_quarter", q(0.25)),
            ("median", q(0.5)),
            ("mean", math::mean(&used)),
            ("upper_quarter", q(0.75)),
            ("highest", q(1.0)),
        ] {
            out[k] = json!(x);
        }
        if own <= 0.0 {
            notes.add("Where the company's own figure is not above 0, that multiple gives no value.");
            return out;
        }
        notes.when(self.shares == 0.0, "Without shares there is no value per share.");
        // From the business to its shares goes through the debt.
        let debt = if enterprise { self.net_debt } else { 0.0 };
        for (k, p) in [("value_low", 0.25), ("value_middle", 0.5), ("value_high", 0.75)] {
            out[k] = json!((q(p) * own - debt) / self.shares);
        }
        out["business_middle"] = json!(q(0.5) * own - debt + self.net_debt);
        out
    }

    /// The middle, over the multiples that gave one, of each value of a share.
    fn answer(&self, rows: Vec<Value>, more: Vec<Vec<f64>>) -> Value {
        let mut all: Vec<Vec<f64>> = rows
            .iter()
            .filter_map(|r| ["value_low", "value_middle", "value_high"].iter().map(|k| r[*k].as_f64()).collect())
            .collect();
        all.extend(more);
        let mut out = json!({"multiples": rows});
        if !all.is_empty() {
            let [low, middle, high] =
                [0, 1, 2].map(|k| math::quantile(&all.iter().map(|r| r[k]).collect::<Vec<_>>(), 0.5));
            out["value_per_share"] = json!({"low": low, "middle": middle, "high": high});
            if let Some(u) = upside(middle, self.price) {
                out["upside"] = json!(u);
            }
        }
        out
    }
}

#[derive(Serialize, Deserialize)]
struct Company {
    name: String,
    market_cap: f64,
    net_debt: f64,
    revenue: f64,
    ebitda: f64,
    ebit: f64,
    net_income: f64,
    book_value: f64,
}

#[derive(Serialize, Deserialize)]
struct Comparables {
    companies: Vec<Company>,
    revenue: f64,
    ebitda: f64,
    ebit: f64,
    net_income: f64,
    book_value: f64,
    net_debt: f64,
    shares: f64,
    price: Option<f64>,
}

impl Default for Comparables {
    fn default() -> Self {
        let c = |name: &str, x: [f64; 7]| Company {
            name: name.into(),
            market_cap: x[0],
            net_debt: x[1],
            revenue: x[2],
            ebitda: x[3],
            ebit: x[4],
            net_income: x[5],
            book_value: x[6],
        };
        Self {
            companies: vec![
                c("Alpha", [1_800.0, 200.0, 1_000.0, 200.0, 160.0, 110.0, 700.0]),
                c("Beta", [900.0, 300.0, 800.0, 150.0, 110.0, 70.0, 500.0]),
                c("Gamma", [3_000.0, -200.0, 1_400.0, 280.0, 230.0, 175.0, 1_100.0]),
                c("Delta", [1_300.0, 500.0, 1_200.0, 200.0, 150.0, 90.0, 650.0]),
            ],
            revenue: 900.0,
            ebitda: 170.0,
            ebit: 135.0,
            net_income: 90.0,
            book_value: 560.0,
            net_debt: 250.0,
            shares: 100.0,
            price: Some(13.0),
        }
    }
}

fn comparables(i: Comparables, notes: &mut Notes) -> Answer {
    let t = Target { net_debt: i.net_debt, shares: i.shares, price: i.price };
    type Of = fn(&Company) -> f64;
    let kinds: [(&str, &str, bool, f64, Of); 5] = [
        ("ev_to_revenue", "Enterprise value / revenue", true, i.revenue, |c| c.revenue),
        ("ev_to_ebitda", "Enterprise value / EBITDA", true, i.ebitda, |c| c.ebitda),
        ("ev_to_ebit", "Enterprise value / EBIT", true, i.ebit, |c| c.ebit),
        ("price_to_earnings", "Price / earnings", false, i.net_income, |c| c.net_income),
        ("price_to_book", "Price / book value", false, i.book_value, |c| c.book_value),
    ];
    let seen = |c: &Company, enterprise: bool, of: Of| {
        multiple(c.market_cap + if enterprise { c.net_debt } else { 0.0 }, of(c))
    };
    let companies: Vec<Value> = i
        .companies
        .iter()
        .map(|c| {
            let mut row = json!({"name": c.name, "enterprise_value": c.market_cap + c.net_debt});
            for (key, _, enterprise, _, of) in kinds {
                row[key] = json!(seen(c, enterprise, of));
            }
            row
        })
        .collect();
    let rows: Vec<Value> = kinds
        .iter()
        .map(|(_, label, enterprise, own, of)| {
            let x: Vec<_> = i.companies.iter().map(|c| seen(c, *enterprise, *of)).collect();
            t.implied(label, *enterprise, *own, &x, notes)
        })
        .collect();
    let mut out = t.answer(rows, vec![]);
    out["companies"] = json!(companies);
    Ok(out)
}

#[derive(Serialize, Deserialize)]
struct Deal {
    name: String,
    year: i64,
    value: f64,
    revenue: f64,
    ebitda: f64,
    ebit: f64,
    premium: Option<f64>,
}

#[derive(Serialize, Deserialize)]
struct Precedents {
    deals: Vec<Deal>,
    since: i64,
    revenue: f64,
    ebitda: f64,
    ebit: f64,
    net_debt: f64,
    shares: f64,
    price: Option<f64>,
}

impl Default for Precedents {
    fn default() -> Self {
        let d = |name: &str, year, x: [f64; 5]| Deal {
            name: name.into(),
            year,
            value: x[0],
            revenue: x[1],
            ebitda: x[2],
            ebit: x[3],
            premium: Some(x[4]),
        };
        Self {
            deals: vec![
                d("Deal A", 2021, [2_400.0, 1_000.0, 210.0, 170.0, 0.32]),
                d("Deal B", 2022, [1_500.0, 800.0, 140.0, 105.0, 0.25]),
                d("Deal C", 2024, [3_600.0, 1_600.0, 300.0, 240.0, 0.38]),
                d("Deal D", 2025, [900.0, 520.0, 85.0, 60.0, 0.21]),
            ],
            since: 0,
            revenue: 900.0,
            ebitda: 170.0,
            ebit: 135.0,
            net_debt: 250.0,
            shares: 100.0,
            price: Some(13.0),
        }
    }
}

fn precedents(i: Precedents, notes: &mut Notes) -> Answer {
    let t = Target { net_debt: i.net_debt, shares: i.shares, price: i.price };
    let deals: Vec<&Deal> = i.deals.iter().filter(|d| d.year >= i.since).collect();
    notes.when(deals.is_empty(), "No deal is from that year or later.");
    type Of = fn(&Deal) -> f64;
    let kinds: [(&str, &str, f64, Of); 3] = [
        ("ev_to_revenue", "Enterprise value / revenue", i.revenue, |d| d.revenue),
        ("ev_to_ebitda", "Enterprise value / EBITDA", i.ebitda, |d| d.ebitda),
        ("ev_to_ebit", "Enterprise value / EBIT", i.ebit, |d| d.ebit),
    ];
    let listed: Vec<Value> = deals
        .iter()
        .map(|d| {
            let mut row = json!({"name": d.name, "year": d.year, "enterprise_value": d.value});
            for (key, _, _, of) in kinds {
                row[key] = json!(multiple(d.value, of(d)));
            }
            if let Some(p) = d.premium {
                row["premium"] = json!(p);
            }
            row
        })
        .collect();
    let rows: Vec<Value> = kinds
        .iter()
        .map(|(_, label, own, of)| {
            t.implied(label, true, *own, &deals.iter().map(|d| multiple(d.value, of(d))).collect::<Vec<_>>(), notes)
        })
        .collect();
    let paid: Vec<f64> = deals.iter().filter_map(|d| d.premium).collect();
    let (mut offers, mut more) = (Vec::new(), Vec::new());
    if let (Some(price), false) = (i.price, paid.is_empty()) {
        for (case, p) in [("Lower quarter", 0.25), ("Middle", 0.5), ("Upper quarter", 0.75)] {
            let premium = math::quantile(&paid, p);
            offers.push(json!({"case": case, "premium": premium, "value": price * (1.0 + premium)}));
        }
        more.push(offers.iter().filter_map(|o| o["value"].as_f64()).collect());
    }
    let mut out = t.answer(rows, more);
    out["deals"] = json!(listed);
    out["by_premium"] = json!(offers);
    Ok(out)
}

#[derive(Serialize, Deserialize)]
struct Range {
    name: String,
    low: f64,
    middle: Option<f64>,
    high: f64,
    weight: f64,
}

#[derive(Serialize, Deserialize)]
struct Methods {
    methods: Vec<Range>,
    price: Option<f64>,
}

impl Default for Methods {
    fn default() -> Self {
        let r =
            |name: &str, low, middle, high| Range { name: name.into(), low, middle: Some(middle), high, weight: 1.0 };
        Self {
            methods: vec![
                r("Discounted cash flow", 13.0, 16.0, 20.0),
                r("Trading comparables", 12.0, 14.5, 17.0),
                r("Precedent deals", 14.0, 17.0, 19.0),
                r("52-week range", 10.0, 13.0, 15.0),
            ],
            price: Some(13.0),
        }
    }
}

fn football(i: Methods, notes: &mut Notes) -> Answer {
    if let Some(m) = i.methods.iter().find(|m| m.low > m.high) {
        return Err(format!("The low of \"{}\" is above its high.", m.name));
    }
    let middle = |m: &Range| m.middle.unwrap_or(0.5 * (m.low + m.high));
    let weight: f64 = i.methods.iter().map(|m| m.weight).sum();
    notes.when(weight == 0.0, "All weights are 0, so there is no weighted value.");
    let mean = |f: &dyn Fn(&Range) -> f64| i.methods.iter().map(|m| m.weight * f(m)).sum::<f64>() / weight;
    let most = |f: fn(f64, f64) -> f64, x: fn(&Range) -> f64| i.methods.iter().map(x).reduce(f).unwrap_or(f64::NAN);
    let (from, to) = (most(f64::max, |m| m.low), most(f64::min, |m| m.high));
    let mut out = json!({
        "methods": i.methods.iter().map(|m| json!({"name": m.name, "low": m.low, "middle": middle(m), "high": m.high, "weight": m.weight})).collect::<Vec<_>>(),
        "lowest": most(f64::min, |m| m.low),
        "highest": most(f64::max, |m| m.high),
        "weighted": {"low": mean(&|m| m.low), "middle": mean(&middle), "high": mean(&|m| m.high)},
        "agreed": if from <= to { json!({"low": from, "high": to}) } else { Value::Null },
    });
    notes.when(from > to, "No single value lies within every range.");
    if let Some(p) = i.price {
        out["price"] = json!(p);
        out["methods_above_price"] = json!(i.methods.iter().filter(|m| middle(m) > p).count());
        if let Some(u) = upside(mean(&middle), i.price) {
            out["upside"] = json!(u);
        }
    }
    Ok(out)
}

#[derive(Serialize, Deserialize)]
struct Part {
    name: String,
    metric: f64,
    low: f64,
    middle: f64,
    high: f64,
    owned: f64,
}

#[derive(Serialize, Deserialize)]
struct Parts {
    parts: Vec<Part>,
    head_office: f64,
    head_office_multiple: f64,
    other_assets: f64,
    net_debt: f64,
    discount: f64,
    shares: f64,
    price: Option<f64>,
}

impl Default for Parts {
    fn default() -> Self {
        let p = |name: &str, metric, low, owned| Part {
            name: name.into(),
            metric,
            low,
            middle: low + 1.0,
            high: low + 2.0,
            owned,
        };
        Self {
            parts: vec![p("Bread", 120.0, 8.0, 1.0), p("Coffee", 60.0, 11.0, 1.0), p("Delivery", 40.0, 6.0, 0.6)],
            head_office: 15.0,
            head_office_multiple: 8.0,
            other_assets: 50.0,
            net_debt: 300.0,
            discount: 0.1,
            shares: 100.0,
            price: Some(13.0),
        }
    }
}

fn parts(i: Parts, notes: &mut Notes) -> Answer {
    if let Some(p) = i.parts.iter().find(|p| p.low > p.middle || p.middle > p.high) {
        return Err(format!("The multiples of \"{}\" must go from low to high.", p.name));
    }
    notes.when(i.shares == 0.0, "Without shares there is no value per share.");
    notes.remark(
        i.parts.iter().any(|p| p.metric < 0.0),
        "A business with a loss counts against the others: a multiple of a loss is a rough guess.",
    );
    let office = i.head_office * i.head_office_multiple;
    let case = |name: &str, f: fn(&Part) -> f64| {
        let gross: f64 = i.parts.iter().map(|p| p.metric * f(p) * p.owned).sum();
        let enterprise = gross - office;
        let equity = enterprise + i.other_assets - i.net_debt;
        // The discount is on what the shareholders hold, so only on a value they have.
        let discount = equity.max(0.0) * i.discount;
        json!({
            "case": name, "businesses": gross, "head_office": -office, "enterprise_value": enterprise,
            "other_assets": i.other_assets, "net_debt": -i.net_debt,
            "group_discount": -discount, "equity_value": equity - discount, "per_share": (equity - discount) / i.shares,
        })
    };
    let whole: f64 = i.parts.iter().map(|p| p.metric * p.middle * p.owned).sum();
    notes.when(whole == 0.0, "The businesses have no value to share out.");
    let cases = [case("Low", |p| p.low), case("Middle", |p| p.middle), case("High", |p| p.high)];
    let value = cases[1]["per_share"].as_f64().unwrap_or(f64::NAN);
    let mut out = json!({
        "value_per_share": value,
        "cases": cases,
        "parts": i.parts.iter().map(|p| json!({
            "name": p.name, "metric": p.metric, "owned": p.owned, "low": p.metric * p.low * p.owned,
            "middle": p.metric * p.middle * p.owned,
            "high": p.metric * p.high * p.owned, "share_of_total": p.metric * p.middle * p.owned / whole,
        })).collect::<Vec<_>>(),
    });
    if let Some(u) = upside(value, i.price) {
        out["upside"] = json!(u);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::super::run;
    use super::super::tests::{close, get, near};
    use super::*;

    #[test]
    fn comparables_by_hand() {
        // Enterprise values 2000, 1200, 2800, 1800 over EBITDA 200, 150, 280,
        // 200: multiples 10, 8, 10, 9. Sorted 8, 9, 10, 10: quartiles
        // 8 + 0.75 = 8.75, 9.5 and 10. On 170 of EBITDA, less 250, over 100.
        let v = run("comparables", json!({})).unwrap();
        let m = &v["multiples"][1];
        close(m, "lower_quarter", 8.75, 1e-12);
        close(m, "median", 9.5, 1e-12);
        close(m, "value_low", (8.75 * 170.0 - 250.0) / 100.0, 1e-12);
        close(m, "value_middle", 13.65, 1e-12);
        close(m, "value_high", 14.5, 1e-12);
        close(m, "business_middle", 9.5 * 170.0, 1e-9);
        // Price to book does not go through the debt.
        let b = &v["multiples"][4];
        near(get(b, "value_middle") * 100.0, get(b, "median") * 560.0, 1e-9);
        // The value given is the middle of the five.
        let mut five: Vec<f64> = v["multiples"].as_array().unwrap().iter().map(|r| get(r, "value_middle")).collect();
        five.sort_by(f64::total_cmp);
        close(&v["value_per_share"], "middle", five[2], 1e-12);
    }

    #[test]
    fn losses_have_no_multiple() {
        let c = |e: f64| json!({"name": "x", "market_cap": 100, "revenue": 50, "net_income": e});
        let v = run("comparables", json!({"companies": [c(10.0), c(-5.0)]})).unwrap();
        let pe = &v["multiples"][3];
        assert_eq!((pe["used"].as_u64(), pe["left_out"].as_u64()), (Some(1), Some(1)));
        assert!(v["companies"][1]["price_to_earnings"].is_null() && v["note"].is_string());
        assert!(run("comparables", json!({"companies": []})).is_err());
        assert!(run("comparables", json!({"companies": vec![c(1.0); 201]})).unwrap_err().contains("200"));
    }

    #[test]
    fn deals_by_hand() {
        // Since 2024 two deals: 3600/300 = 12 and 900/85; the middle is their
        // average. Premiums 38% and 21% average to 29.5% on a price of 13.
        let v = run("precedents", json!({"since": 2024})).unwrap();
        close(&v["multiples"][1], "median", (12.0 + 900.0 / 85.0) / 2.0, 1e-12);
        close(&v["by_premium"][1], "value", 13.0 * 1.295, 1e-12);
        let v = run("precedents", json!({"since": 2999})).unwrap();
        assert!(v["note"].as_str().unwrap().contains("No deal"));
    }

    #[test]
    fn a_football_field_by_hand() {
        // Lows 13, 12, 14, 10; highs 20, 17, 19, 15: all agree from 14 to 15.
        let v = run("football_field", json!({})).unwrap();
        close(&v["agreed"], "low", 14.0, 0.0);
        close(&v["agreed"], "high", 15.0, 0.0);
        close(&v["weighted"], "middle", (16.0 + 14.5 + 17.0 + 13.0) / 4.0, 1e-12);
        let two =
            json!({"methods": [{"name": "a", "low": 1, "high": 2}, {"name": "b", "low": 3, "high": 5, "weight": 3}]});
        let v = run("football_field", two).unwrap();
        assert!(v["agreed"].is_null() && v["note"].is_string());
        close(&v["weighted"], "middle", (1.5 + 3.0 * 4.0) / 4.0, 1e-12);
        assert!(run("football_field", json!({"methods": [{"name": "a", "low": 3, "high": 2}]})).is_err());
    }

    #[test]
    fn parts_by_hand() {
        // 120·9 + 60·12 + 40·7·0.6 = 1080 + 720 + 168 = 1968; less 15·8 = 120 is
        // 1848; + 50 − 300 = 1598; less a tenth is 1438.2.
        let v = run("sum_of_parts", json!({})).unwrap();
        close(&v["cases"][1], "enterprise_value", 1848.0, 1e-9);
        close(&v["cases"][1], "equity_value", 1438.2, 1e-9);
        close(&v, "value_per_share", 14.382, 1e-12);
        near(v["parts"].as_array().unwrap().iter().map(|p| get(p, "share_of_total")).sum(), 1.0, 1e-12);
    }
}
