//! The chance that a debt isn't paid: read from share prices, from credit
//! default swaps, from ratings and from accounts, and what it may cost.

use super::super::math::{inv_cdf, root, Mat};
use super::curves::{curve_inputs, periods, Curve, CurveIn};
use super::form::{bars, choice, figure, form, frequency, int, lines, matrix, money, needed, num, or, rate, rows, table, tip, when};
use super::options::{black, Side};
use super::tools::{norm, norm2};
use serde::Deserialize;
use serde_json::{json, Value};

// ---- the firm as an option -------------------------------------------------

/// What a firm is worth and how much that moves, from what its shares are worth
/// and how much they move: Merton (1974), the shares being a call on the firm
/// struck at its debt. Two equations, one search inside the other.
pub fn firm(equity: f64, moves: f64, debt: f64, t: f64, r: f64) -> Option<(f64, f64)> {
    let owed = debt * (-r * t).exp();
    // For a given volatility the worth lies between the equity and both together.
    let worth = |v: f64| root(|a| black(Side::Call, a, owed, v * t.sqrt()) - equity, equity, equity + owed);
    let off = |v: f64| {
        worth(v).map_or(f64::NAN, |a| {
            let d1 = (a / owed).ln() / (v * t.sqrt()) + 0.5 * v * t.sqrt();
            norm(d1) * v * a - moves * equity
        })
    };
    // The firm moves less than its shares do.
    let v = root(off, moves * 1e-6, moves)?;
    Some((worth(v)?, v))
}

#[derive(Debug, Deserialize)]
struct FirmIn {
    equity: f64,
    equity_volatility: f64,
    debt: f64,
    years: f64,
    rate: f64,
    asset_growth: Option<f64>,
}

pub fn default_risk(input: Value) -> Result<Value, String> {
    let i: FirmIn = super::read(input)?;
    let (a, v) = firm(i.equity, i.equity_volatility, i.debt, i.years, i.rate)
        .ok_or("no worth of the firm fits these inputs: they are too extreme")?;
    let sd = v * i.years.sqrt();
    let owed = i.debt * (-i.rate * i.years).exp();
    let away = |growth: f64| ((a / i.debt).ln() + growth * i.years) / sd - 0.5 * sd;
    let d2 = away(i.rate);
    let held = a - i.equity;
    let bad = norm(-d2);
    let real = i.asset_growth.map(away);
    Ok(json!({
        "default_probability": bad,
        "distance_to_default": d2,
        "expected_default_probability": real.map(|d| norm(-d)),
        "expected_distance_to_default": real,
        "asset_value": a,
        "asset_volatility": v,
        "debt_value": held,
        "credit_spread": (owed / held).ln() / i.years,
        "expected_loss": 1.0 - held / owed,
        // What the firm would be worth if it failed, against its debt.
        "recovery_rate": 1.0 - (1.0 - held / owed) / bad,
        "debt_to_assets": owed / a,
    }))
}

// ---- default swaps ---------------------------------------------------------

/// Chances of default a year, level between dates and beyond the last.
#[derive(Debug, Clone, Default)]
pub struct Hazard {
    pub steps: Vec<(f64, f64)>,
}

impl Hazard {
    pub fn at(&self, t: f64) -> f64 {
        self.steps.iter().find(|s| t <= s.0).or(self.steps.last()).map_or(0.0, |s| s.1)
    }

    /// The chance of no default up to `t`.
    pub fn survival(&self, t: f64) -> f64 {
        let (mut sum, mut from) = (0.0, 0.0);
        for (i, (to, h)) in self.steps.iter().enumerate() {
            let to = if i + 1 == self.steps.len() { t } else { to.min(t) };
            if to > from {
                sum += h * (to - from);
                from = to;
            }
        }
        (-sum).exp()
    }

    /// A swap to `t`: what it pays out on a default, and what 1 a year paid for
    /// it is worth. Defaults come halfway through a period (Hull).
    pub fn legs(&self, c: &Curve, t: f64, f: f64, recovery: f64) -> (f64, f64) {
        let (mut out, mut year, mut alive) = (0.0, 0.0, 1.0);
        for (end, part) in periods(t, f) {
            let next = self.survival(end);
            let mid = c.df(end - 0.5 * part) * (alive - next);
            out += (1.0 - recovery) * mid;
            // Up to a default half a period's premium is still owed.
            year += part * (c.df(end) * next + 0.5 * mid);
            alive = next;
        }
        (out, year)
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Spread {
    pub years: f64,
    pub spread: f64,
}

/// Hazard rates that price every quoted spread, each from the ones before it.
pub fn bootstrap(quotes: &[Spread], c: &Curve, f: f64, recovery: f64) -> Result<Hazard, String> {
    let mut all = Hazard::default();
    for q in quotes {
        let at = |h: f64| {
            let mut next = all.clone();
            next.steps.push((q.years, h));
            let (out, year) = next.legs(c, q.years, f, recovery);
            out - q.spread * year
        };
        let h = root(at, 0.0, 0.5).or_else(|| root(at, 0.0, 100.0)).ok_or_else(|| {
            format!("no chance of default gives the spread at {} years: it is too low after the ones before it, or too high", q.years)
        })?;
        all.steps.push((q.years, h));
    }
    Ok(all)
}

#[derive(Debug, Deserialize)]
struct CdsIn {
    given: String,
    spreads: Vec<Spread>,
    hazard_rate: f64,
    recovery: f64,
    frequency: f64,
    contract_years: f64,
    contract_spread: f64,
    notional: f64,
    #[serde(flatten)]
    curve: CurveIn,
}

pub fn cds(input: Value) -> Result<Value, String> {
    let i: CdsIn = super::read(input)?;
    let c = i.curve.build()?;
    let mut quotes = i.spreads.clone();
    quotes.sort_by(|a, b| a.years.total_cmp(&b.years));
    let h = if i.given == "hazard_rate" {
        Hazard { steps: vec![(i.contract_years, i.hazard_rate)] }
    } else if quotes.is_empty() || quotes.windows(2).any(|w| w[1].years - w[0].years < 1e-6) {
        return Err("give at least one spread, and one a date".into());
    } else {
        bootstrap(&quotes, &c, i.frequency, i.recovery)?
    };
    let (out, year) = h.legs(&c, i.contract_years, i.frequency, i.recovery);
    let dates: Vec<f64> = h.steps.iter().map(|s| s.0).collect();
    let table: Vec<Value> = dates
        .iter()
        .map(|t| {
            let (out, year) = h.legs(&c, *t, i.frequency, i.recovery);
            json!({
                "years": t, "spread": out / year, "hazard_rate": h.at(*t), "survival": h.survival(*t),
                "default_probability": 1.0 - h.survival(*t), "rule_of_thumb": out / year / (1.0 - i.recovery),
            })
        })
        .collect();
    let last = dates.iter().fold(i.contract_years, |m, t| m.max(*t));
    Ok(json!({
        "fair_spread": out / year,
        "value_to_buyer": i.notional * (out - i.contract_spread * year),
        "default_probability": 1.0 - h.survival(i.contract_years),
        "annuity": year,
        "protection": i.notional * out,
        "premiums": i.notional * i.contract_spread * year,
        "dates": table,
        "chart": (0..=60).map(|j| last * j as f64 / 60.0)
            .map(|t| json!({"years": t, "survival": h.survival(t), "default_probability": 1.0 - h.survival(t)})).collect::<Vec<_>>(),
    }))
}

// ---- losses of a portfolio -------------------------------------------------

/// The share of many alike loans that default in a year so bad that only
/// 1 − `sure` are worse: Vasicek (1987).
pub fn worst_share(p: f64, rho: f64, sure: f64) -> f64 {
    norm((inv_cdf(p) + rho.sqrt() * inv_cdf(sure)) / (1.0 - rho).sqrt())
}

#[derive(Debug, Deserialize)]
struct Loan {
    name: Option<String>,
    amount: f64,
    default_probability: f64,
    loss_given_default: f64,
    loss_spread: f64,
}

#[derive(Debug, Deserialize)]
struct LossIn {
    loans: Vec<Loan>,
    correlation: f64,
    confidence: f64,
}

pub fn credit_loss(input: Value) -> Result<Value, String> {
    let i: LossIn = super::read(input)?;
    if i.loans.is_empty() {
        return Err("give at least one loan".into());
    }
    // One loan's loss: its mean, and the variance of a default times that of
    // how much is lost (Ong, 1999).
    let mean = |l: &Loan| l.amount * l.default_probability * l.loss_given_default;
    let spread = |l: &Loan| {
        let p = l.default_probability;
        l.amount * (p * l.loss_spread.powi(2) + l.loss_given_default.powi(2) * p * (1.0 - p)).sqrt()
    };
    let bad = |l: &Loan| worst_share(l.default_probability, i.correlation, i.confidence);
    let mut variance: f64 = i.loans.iter().map(|l| spread(l).powi(2)).sum();
    for (n, a) in i.loans.iter().enumerate() {
        for b in &i.loans[..n] {
            // Both default when two normals with this correlation fall low enough.
            let (p, q) = (a.default_probability, b.default_probability);
            let both = norm2(inv_cdf(p), inv_cdf(q), i.correlation);
            variance += 2.0 * a.amount * a.loss_given_default * b.amount * b.loss_given_default * (both - p * q);
        }
    }
    let all: f64 = i.loans.iter().map(|l| l.amount).sum();
    let expected: f64 = i.loans.iter().map(mean).sum();
    let worst: f64 = i.loans.iter().map(|l| l.amount * l.loss_given_default * bad(l)).sum();
    let table: Vec<Value> = i
        .loans
        .iter()
        .enumerate()
        .map(|(n, l)| {
            json!({
                "name": l.name.clone().unwrap_or_else(|| format!("Loan {}", n + 1)), "amount": l.amount, "expected_loss": mean(l),
                "unexpected_loss": spread(l), "worst_default_rate": bad(l), "worst_loss": l.amount * l.loss_given_default * bad(l),
            })
        })
        .collect();
    Ok(json!({
        "expected_loss": expected,
        "expected_loss_share": expected / all,
        "unexpected_loss": variance.max(0.0).sqrt(),
        "worst_loss": worst,
        "capital": worst - expected,
        "total_amount": all,
        "loans": table,
    }))
}

// ---- ratings ---------------------------------------------------------------

const GRADES: [&str; 8] = ["AAA", "AA", "A", "BBB", "BB", "B", "CCC", "D"];

/// Round numbers in the shape agencies publish; not any agency's figures.
const MOVES: [[f64; 8]; 7] = [
    [0.9, 0.09, 0.008, 0.0015, 0.0005, 0.0, 0.0, 0.0],
    [0.006, 0.9, 0.085, 0.007, 0.001, 0.0006, 0.0002, 0.0002],
    [0.0005, 0.02, 0.91, 0.06, 0.006, 0.002, 0.0009, 0.0006],
    [0.0002, 0.0015, 0.04, 0.89, 0.055, 0.009, 0.0025, 0.0018],
    [0.0001, 0.0005, 0.002, 0.055, 0.82, 0.1, 0.014, 0.0084],
    [0.0, 0.0004, 0.0015, 0.003, 0.055, 0.83, 0.065, 0.0451],
    [0.0, 0.0, 0.002, 0.004, 0.01, 0.14, 0.564, 0.28],
];

#[derive(Debug, Deserialize)]
struct Moves {
    from: String,
    #[serde(flatten)]
    to: std::collections::HashMap<String, f64>,
}

#[derive(Debug, Deserialize)]
struct RatingIn {
    rating: String,
    years: usize,
    moves: Vec<Moves>,
}

pub fn rating(input: Value) -> Result<Value, String> {
    let i: RatingIn = super::read(input)?;
    // Whoever has defaulted stays there.
    let mut m = Mat::new(8, 8, |a, b| f64::from(a == 7 && b == 7));
    for (n, grade) in GRADES[..7].iter().enumerate() {
        let mut mine = i.moves.iter().filter(|r| r.from == *grade);
        let (Some(row), None) = (mine.next(), mine.next()) else {
            return Err(format!("the table needs one row for {grade}"));
        };
        let chances = GRADES.map(|g| row.to.get(g).copied().unwrap_or(0.0));
        let sum: f64 = chances.iter().sum();
        if (sum - 1.0).abs() > 0.011 {
            return Err(format!("the chances in the row for {grade} add up to {:.1}%, not 100%", 100.0 * sum));
        }
        (0..8).for_each(|j| m[(n, j)] = chances[j] / sum);
    }
    let start = GRADES.iter().position(|g| *g == i.rating).ok_or("unknown rating")?;
    let mut now = Mat::eye(8);
    let mut path = vec![];
    for year in 1..=i.years {
        let before = now[(start, 7)];
        now = now.mul(&m);
        let mut row = json!({"years": year, "this_year": now[(start, 7)] - before});
        (0..7).for_each(|g| row[GRADES[g]] = json!(now[(g, 7)]));
        path.push(row);
    }
    Ok(json!({
        "default_probability": now[(start, 7)],
        "same_rating_probability": now[(start, start)],
        "ratings_then": (0..8).map(|j| json!({"rating": GRADES[j], "chance": now[(start, j)]})).collect::<Vec<_>>(),
        "defaults": path,
        "table": {
            "from": GRADES[..7], "to": GRADES, "chances": (0..7).map(|n| now.row(n).to_vec()).collect::<Vec<_>>(),
        },
    }))
}

// ---- accounts --------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct AltmanIn {
    kind: String,
    working_capital: f64,
    retained_earnings: f64,
    operating_profit: f64,
    equity: f64,
    sales: f64,
    total_assets: f64,
    total_liabilities: f64,
}

/// Altman's scores: listed manufacturers (1968), private ones (1983), and all
/// other firms (1995), with a constant of 3.25 for emerging markets.
pub fn altman(input: Value) -> Result<Value, String> {
    let i: AltmanIn = super::read(input)?;
    // Weights, a constant, and the scores below which it is grave and above which it is safe.
    let (w, add, grave, safe) = match i.kind.as_str() {
        "listed" => ([1.2, 1.4, 3.3, 0.6, 1.0], 0.0, 1.81, 2.99),
        "private" => ([0.717, 0.847, 3.107, 0.42, 0.998], 0.0, 1.23, 2.9),
        "other" => ([6.56, 3.26, 6.72, 1.05, 0.0], 0.0, 1.1, 2.6),
        _ => ([6.56, 3.26, 6.72, 1.05, 0.0], 3.25, 4.35, 5.85),
    };
    let a = i.total_assets;
    let ratios = [i.working_capital / a, i.retained_earnings / a, i.operating_profit / a, i.equity / i.total_liabilities, i.sales / a];
    let names = ["Working capital to assets", "Retained earnings to assets", "Operating profit to assets", "Equity to liabilities", "Sales to assets"];
    let score = add + w.iter().zip(&ratios).map(|(w, r)| w * r).sum::<f64>();
    let parts: Vec<Value> = (0..5)
        .filter(|k| w[*k] > 0.0)
        .map(|k| json!({"name": names[k], "ratio": ratios[k], "weight": w[k], "points": w[k] * ratios[k]}))
        .collect();
    let zone = if score > safe { "Safe" } else if score < grave { "Distress" } else { "Grey" };
    Ok(json!({"score": score, "zone": zone, "distress_below": grave, "safe_above": safe, "parts": parts}))
}

pub fn forms() -> Vec<Value> {
    let spreads = json!([(1.0, 0.008), (3.0, 0.011), (5.0, 0.014), (7.0, 0.0155), (10.0, 0.017)]
        .map(|(years, spread)| json!({"years": years, "spread": spread})));
    let mut cds = vec![
        choice("given", "Start from", "spreads", &[("spreads", "Market spreads"), ("hazard_rate", "A chance of default a year")]),
        when(table("spreads", "Credit default swap spreads", spreads, 40, vec![
            needed(num("years", "Years", Value::Null, 0.1, 100.0)),
            needed(rate("spread", "Spread a year", Value::Null, 0.0, 10.0)),
        ]), "given", &["spreads"]),
        when(tip(rate("hazard_rate", "Chance of default a year", 0.02, 0.0, 10.0), "The hazard rate: the pace at which defaults come."), "given", &["hazard_rate"]),
        tip(rate("recovery", "Paid back after a default", 0.4, 0.0, 0.99), "Also called the recovery rate; 40% is the usual assumption."),
        frequency("frequency", "Payments a year", 4),
        num("contract_years", "Your contract runs, years", 5.0, 0.1, 100.0),
        rate("contract_spread", "Your contract's spread", 0.01, 0.0, 10.0),
        money("notional", "Amount insured", 1_000_000.0, 0.01, 1e12),
    ];
    cds.extend(curve_inputs());
    let loan = |name: &str, amount: f64, p: f64, lost: f64| {
        json!({"name": name, "amount": amount, "default_probability": p, "loss_given_default": lost})
    };
    let grades: Vec<(&str, &str)> = GRADES[..7].iter().map(|g| (*g, *g)).collect();
    let mut columns = vec![needed(choice("from", "From", Value::Null, &grades))];
    columns.extend(GRADES.map(|g| rate(g, if g == "D" { "Default" } else { g }, 0.0, 0.0, 1.0)));
    let moves: Vec<Value> = (0..7)
        .map(|n| {
            let mut row = json!({"from": GRADES[n]});
            (0..8).for_each(|j| row[GRADES[j]] = json!(MOVES[n][j]));
            row
        })
        .collect();
    let owned = |key: &str, label: &str, default: f64| money(key, label, default, -1e15, 1e15);
    vec![
        form("default_risk", "Credit", "Default risk from share prices",
            "Reads from a firm's share price and how much it moves what the whole firm is worth and how likely it is not to pay its debt.",
            vec![
                tip(money("equity", "Worth of all shares", 3_000_000.0, 1e-3, 1e15), "The market capitalisation."),
                rate("equity_volatility", "Volatility of the shares", 0.8, 0.01, 5.0),
                tip(money("debt", "Debt to be paid back", 10_000_000.0, 1e-3, 1e15), "Taken as one payment at the end."),
                num("years", "Years until then", 1.0, 0.01, 50.0),
                tip(rate("rate", "Interest rate", 0.05, -0.2, 1.0), "A year, compounded continuously."),
                or(rate("asset_growth", "Expected growth of the firm a year", 0.08, -2.0, 2.0), "none"),
            ], vec![
                tip(figure("default_probability", "Chance of default", "rate"), "As priced in by the market, which counts fear as well as chance."),
                tip(figure("distance_to_default", "Distance to default", "number"), "How many standard deviations the firm's worth is above its debt."),
                tip(figure("expected_default_probability", "Chance of default at the growth expected", "rate"), "With the growth you expect instead of the interest rate."),
                figure("expected_distance_to_default", "Distance to default at that growth", "number"),
                figure("asset_value", "Worth of the whole firm", "money"),
                figure("asset_volatility", "Volatility of the firm", "rate"),
                figure("debt_value", "Worth of the debt", "money"),
                tip(figure("credit_spread", "Fair extra yield on the debt", "rate"), "Over the interest rate, a year."),
                tip(figure("expected_loss", "Expected loss on the debt", "rate"), "Against the same debt without risk."),
                figure("recovery_rate", "Paid back if it defaults", "rate"),
                figure("debt_to_assets", "Debt to worth of the firm", "rate"),
            ]),
        form("cds", "Credit", "Credit default swap",
            "Turns the price of insurance against a default into chances of default, and values a contract you hold.",
            cds, vec![
                figure("fair_spread", "Fair spread for your contract", "rate"),
                tip(figure("value_to_buyer", "Worth to the insured side", "money"), "Below 0 the other side gains."),
                figure("default_probability", "Chance of default over the contract", "rate"),
                lines("chart", "Chance of no default, and of one, up to each year", ("years", "number"), &[
                    ("survival", "No default", "rate"), ("default_probability", "Default", "rate"),
                ]),
                rows("dates", "At each date", &[
                    ("years", "Years", "number"), ("spread", "Fair spread", "rate"), ("hazard_rate", "Chance a year, then", "rate"),
                    ("survival", "No default up to then", "rate"), ("default_probability", "Default up to then", "rate"),
                    ("rule_of_thumb", "Spread over loss (rule of thumb)", "rate"),
                ]),
                figure("protection", "Worth of the insurance", "money"),
                figure("premiums", "Worth of the payments for it", "money"),
                tip(figure("annuity", "Worth of 1 a year until a default", "number"), "Also called the risky annuity."),
            ]),
        form("credit_loss", "Credit", "Losses on loans",
            "What a set of loans loses in an average year, how much that varies, and in a very bad year.",
            vec![
                table("loans", "Loans", json!([
                    loan("Retail", 40_000_000.0, 0.02, 0.4), loan("Small firms", 25_000_000.0, 0.035, 0.45), loan("Large firms", 35_000_000.0, 0.008, 0.5),
                ]), 100, vec![
                    json!({"key": "name", "label": "Name", "type": "text", "default": null}),
                    needed(money("amount", "Amount", Value::Null, 0.01, 1e15)),
                    needed(rate("default_probability", "Chance of default a year", Value::Null, 0.0, 1.0)),
                    rate("loss_given_default", "Lost if it defaults", 0.45, 0.0, 1.0),
                    tip(rate("loss_spread", "Spread of that loss", 0.0, 0.0, 0.5), "Its standard deviation."),
                ]),
                tip(rate("correlation", "How much they fail together", 0.15, 0.0, 0.99), "The correlation of what the borrowers are worth."),
                rate("confidence", "How bad a year to look at", 0.999, 0.5, 0.99999),
            ], vec![
                figure("expected_loss", "Average loss a year", "money"),
                figure("expected_loss_share", "As a share of the loans", "rate"),
                tip(figure("worst_loss", "Loss in the bad year", "money"), "By Vasicek's formula, which takes each line for many small alike loans."),
                tip(figure("capital", "Capital to hold for it", "money"), "The bad year's loss less the average one."),
                tip(figure("unexpected_loss", "Unexpected loss", "money"), "One standard deviation of the yearly loss, each line being one loan."),
                figure("total_amount", "All loans", "money"),
                rows("loans", "Each line", &[
                    ("name", "Name", "text"), ("amount", "Amount", "money"), ("expected_loss", "Average loss", "money"), ("unexpected_loss", "Unexpected loss", "money"),
                    ("worst_default_rate", "Defaults in the bad year", "rate"), ("worst_loss", "Loss in the bad year", "money"),
                ]),
            ]),
        form("rating", "Credit", "Rating changes",
            "Where a borrower's rating may stand after some years, and how likely a default is by then, if each year is like the table. The table holds round example numbers, not a rating agency's: put real ones in for real use.",
            vec![
                choice("rating", "Rating now", "BBB", &grades),
                int("years", "Years ahead", 5, 1, 50),
                tip(table("moves", "Chance of moving within a year", json!(moves), 7, columns),
                    "Example figures in round numbers: replace them with an agency's published table. Each row adds up to 100%."),
            ], vec![
                figure("default_probability", "Chance of default by then", "rate"),
                figure("same_rating_probability", "Chance of the same rating then", "rate"),
                bars("ratings_then", "Rating then", "rating", "chance", "rate"),
                lines("defaults", "Chance of default over time, by rating now", ("years", "integer"),
                    &GRADES[..7].iter().map(|g| (*g, *g, "rate")).collect::<Vec<_>>()),
                rows("defaults", "Defaults year by year, from the rating chosen", &[("years", "Year", "integer"), ("this_year", "Defaults in that year", "rate")]),
                matrix("table.chances", "From each rating now (down) to each rating then (across)", "table.from", "table.to", "rate"),
            ]),
        form("altman", "Credit", "Altman's bankruptcy score",
            "Adds up five ratios from a firm's accounts into one score that tells healthy firms from those close to failing.",
            vec![
                choice("kind", "Kind of firm", "listed", &[
                    ("listed", "Manufacturer with listed shares"), ("private", "Manufacturer without listed shares"),
                    ("other", "Any other firm"), ("emerging", "Firm in an emerging market"),
                ]),
                tip(owned("working_capital", "Working capital", 170_000.0), "What is due within a year to the firm less what it owes within a year."),
                owned("retained_earnings", "Retained earnings", 300_000.0),
                tip(owned("operating_profit", "Operating profit", 60_000.0), "Before interest and tax."),
                tip(owned("equity", "Equity", 380_000.0), "Market value of the shares if they are listed, otherwise the value in the accounts."),
                when(owned("sales", "Sales", 2_200_000.0), "kind", &["listed", "private"]),
                money("total_assets", "Total assets", 670_000.0, 1e-3, 1e15),
                money("total_liabilities", "Total liabilities", 240_000.0, 1e-3, 1e15),
            ], vec![
                figure("score", "Score", "number"),
                tip(figure("zone", "Zone", "text"), "Safe, grey or distress, by Altman's own limits."),
                figure("distress_below", "Distress below", "number"),
                figure("safe_above", "Safe above", "number"),
                bars("parts", "Where the points come from", "name", "points", "number"),
                rows("parts", "In figures", &[("name", "Ratio", "text"), ("ratio", "Value", "number"), ("weight", "Weight", "number"), ("points", "Points", "number")]),
            ]),
    ]
}

#[cfg(test)]
mod tests {
    use super::super::run;
    use super::super::tools::near;
    use super::*;

    fn get(v: &Value, key: &str) -> f64 {
        v[key].as_f64().unwrap()
    }

    #[test]
    fn a_firm_against_hull() {
        // Hull, "Credit risk": shares of 3 with a volatility of 80%, a debt of 10 in a
        // year, 5%: the firm is worth 12.40 and moves 21.23%, a default has a chance of
        // 12.7%, the debt is worth 9.40 and loses 1.2% on average.
        let out = run("default_risk", json!({"equity": 3.0, "debt": 10.0})).unwrap();
        near(get(&out, "asset_value"), 12.40, 5e-3);
        near(get(&out, "asset_volatility"), 0.2123, 5e-5);
        near(get(&out, "default_probability"), 0.127, 5e-4);
        near(get(&out, "debt_value"), 9.40, 5e-3);
        near(get(&out, "expected_loss"), 0.012, 5e-4);
    }

    #[test]
    fn a_firm_solves_both_its_equations() {
        for (e, s, d, t) in [(3.0, 0.8, 10.0, 1.0), (100.0, 0.2, 1.0, 5.0), (1.0, 1.5, 100.0, 0.5), (50.0, 0.3, 50.0, 10.0), (1.0, 0.01, 1.0, 1.0)] {
            let (a, v) = firm(e, s, d, t, 0.03).unwrap();
            let owed = d * f64::exp(-0.03 * t);
            near(black(Side::Call, a, owed, v * f64::sqrt(t)), e, 1e-9 * a);
            let d1 = (a / owed).ln() / (v * f64::sqrt(t)) + 0.5 * v * f64::sqrt(t);
            near(norm(d1) * v * a / e, s, 1e-8);
        }
        // Loss, chance and recovery hang together.
        let out = run("default_risk", json!({})).unwrap();
        near(get(&out, "default_probability") * (1.0 - get(&out, "recovery_rate")), get(&out, "expected_loss"), 1e-13);
    }

    #[test]
    fn a_default_swap_against_hull() {
        // Hull, "Credit derivatives": 2% of those left default each year, halfway
        // through it, 40% is paid back, 5%, five years, paid yearly: 124 points.
        let of = |h: f64| run("cds", json!({
            "given": "hazard_rate", "hazard_rate": h, "frequency": 1, "contract_spread": 0.0124, "notional": 1.0, "curve": [{"years": 1.0, "rate": 0.05}],
        })).unwrap();
        let out = of(-(0.98_f64.ln()));
        near(get(&out, "fair_spread"), 0.0124, 5e-5);
        near(get(&out, "protection"), 0.0511, 5e-5);
        near(get(&out, "annuity"), 4.0704 + 0.0426, 1e-4);
        near(get(&out, "default_probability"), 1.0 - 0.98_f64.powi(5), 1e-14);
    }

    #[test]
    fn default_curves_price_their_spreads() {
        let out = run("cds", json!({})).unwrap();
        for (row, spread) in out["dates"].as_array().unwrap().iter().zip([0.008, 0.011, 0.014, 0.0155, 0.017]) {
            near(get(row, "spread"), spread, 1e-13);
            assert!((get(row, "rule_of_thumb") - spread / 0.6).abs() < 1e-12);
        }
        near(get(&out, "fair_spread"), 0.014, 1e-13);
        near(get(&out, "value_to_buyer"), 1e6 * 0.004 * get(&out, "annuity"), 1e-6);
        let h = Hazard { steps: vec![(1.0, 0.01), (3.0, 0.03)] };
        near(h.survival(2.5), f64::exp(-0.01 - 0.045), 1e-15);
        near(h.survival(5.0), f64::exp(-0.01 - 0.12), 1e-15);
        // A spread that collapses would need defaults to be undone.
        let bad = json!({"spreads": [{"years": 1.0, "spread": 0.05}, {"years": 2.0, "spread": 0.001}]});
        assert!(run("cds", bad).unwrap_err().contains("2 years"));
        // No premium, no risk.
        assert_eq!(get(&run("cds", json!({"spreads": [{"years": 5.0, "spread": 0.0}]})).unwrap(), "default_probability"), 0.0);
    }

    #[test]
    fn losses_against_hull() {
        // Hull, "Credit risk": 100 million of loans at 2%, a correlation of 0.1 and 60%
        // paid back: in 999 years of 1,000 at most 12.8% default, a loss of 5.13 million.
        near(worst_share(0.02, 0.1, 0.999), 0.128, 5e-4);
        let out = run("credit_loss", json!({
            "loans": [{"amount": 100.0, "default_probability": 0.02, "loss_given_default": 0.4}], "correlation": 0.1,
        })).unwrap();
        near(get(&out, "worst_loss"), 5.13, 5e-3);
        near(get(&out, "expected_loss"), 0.8, 1e-14);
        near(get(&out, "unexpected_loss"), 40.0 * f64::sqrt(0.02 * 0.98), 1e-12);
        // Without correlation variances add up; with nearly all of it, deviations do.
        let two = |rho: f64| {
            let loan = json!({"amount": 100.0, "default_probability": 0.02, "loss_given_default": 0.4});
            get(&run("credit_loss", json!({"loans": [loan, loan], "correlation": rho})).unwrap(), "unexpected_loss")
        };
        near(two(0.0), 2.0_f64.sqrt() * 5.6, 1e-12);
        assert!(two(0.99) > 1.9 * 5.6 && two(0.99) < 2.0 * 5.6 && two(0.3) > two(0.0));
    }

    #[test]
    fn ratings_move_year_by_year() {
        let at = |years: i64| run("rating", json!({"years": years, "rating": "BB"})).unwrap();
        let (one, two, five) = (at(1), at(2), at(5));
        near(get(&one, "default_probability"), MOVES[4][7], 1e-12);
        // Two years by hand: where it goes first, then the default from there.
        let by_hand: f64 = (0..7).map(|j| MOVES[4][j] * MOVES[j][7]).sum::<f64>() + MOVES[4][7];
        near(get(&two, "default_probability"), by_hand, 1e-12);
        near(five["ratings_then"].as_array().unwrap().iter().map(|r| get(r, "chance")).sum(), 1.0, 1e-12);
        let path = five["defaults"].as_array().unwrap();
        near(path.iter().map(|r| get(r, "this_year")).sum(), get(&five, "default_probability"), 1e-14);
        let sums: Vec<f64> = MOVES.iter().map(|r| r.iter().sum()).collect();
        sums.iter().for_each(|s| near(*s, 1.0, 1e-9));
        let bad = json!({"moves": [{"from": "AAA", "AAA": 0.5}]});
        assert!(run("rating", bad).unwrap_err().contains("50.0%"));
        assert!(run("rating", json!({"moves": []})).unwrap_err().contains("AAA"));
    }

    #[test]
    fn altman_against_hull() {
        // Hull, "Credit risk", the accounts used as defaults here: 5.46.
        let out = run("altman", json!({})).unwrap();
        near(get(&out, "score"), 5.46, 5e-3);
        assert_eq!(out["zone"], "Safe");
        let of = |kind: &str| run("altman", json!({"kind": kind, "operating_profit": -200_000.0, "retained_earnings": -100_000.0})).unwrap();
        near(get(&of("emerging"), "score") - get(&of("other"), "score"), 3.25, 1e-12);
        assert_eq!(of("other")["parts"].as_array().unwrap().len(), 4);
    }
}
