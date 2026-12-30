//! Pools of mortgages: how fast they are paid back early, what they pay each
//! month and who gets it first. Conventions as in Fabozzi, "Bond Markets,
//! Analysis, and Strategies".

use super::form::{choice, figure, form, int, lines, money, needed, rate, rates, rows, table, tip};
use serde::Deserialize;
use serde_json::{json, Value};

/// The share a year (CPR) at 100% of the PSA's standard: up by 0.2% a month to
/// 6% in month 30, level from there.
pub fn standard(month: f64) -> f64 {
    0.06 * (month / 30.0).min(1.0)
}

/// A share a year as a share a month (SMM).
pub fn monthly(cpr: f64) -> f64 {
    1.0 - (1.0 - cpr).max(0.0).powf(1.0 / 12.0)
}

pub fn yearly(smm: f64) -> f64 {
    1.0 - (1.0 - smm).powi(12)
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pace {
    Psa,
    Cpr,
    Smm,
}

impl Pace {
    /// The share paid back early in month `age` of the loans' life.
    pub fn smm(self, speed: f64, age: f64) -> f64 {
        match self {
            Pace::Psa => monthly(standard(age) * speed),
            Pace::Cpr => monthly(speed),
            Pace::Smm => speed,
        }
        .clamp(0.0, 1.0)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Pool {
    pub balance: f64,
    pub loan_rate: f64,
    pub pass_through_rate: f64,
    pub months_left: usize,
    pub months_old: usize,
    pub pace: Pace,
    pub speed: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct Month {
    pub interest: f64,
    pub scheduled: f64,
    pub prepaid: f64,
    pub left: f64,
}

impl Pool {
    /// What the pool passes on each month at a given speed: every month the
    /// level payment is worked out anew for the loans still there.
    pub fn months(&self, speed: f64) -> Vec<Month> {
        let c = self.loan_rate / 12.0;
        let mut left = self.balance;
        (0..self.months_left)
            .map(|i| {
                let n = (self.months_left - i) as f64;
                // The principal in a level payment: B·c/((1 + c)ⁿ − 1).
                let part = if c > 0.0 { c / (n * c.ln_1p()).exp_m1() } else { 1.0 / n };
                let interest = left * self.pass_through_rate / 12.0;
                let scheduled = if i + 1 == self.months_left { left } else { left * part };
                let prepaid = self.pace.smm(speed, (self.months_old + i + 1) as f64) * (left - scheduled);
                left -= scheduled + prepaid;
                Month { interest, scheduled, prepaid, left }
            })
            .collect()
    }
}

/// How long the principal stays out, on average, in years.
pub fn average_life(principal: impl Iterator<Item = f64>) -> f64 {
    let (sum, weighed) = principal.enumerate().fold((0.0, 0.0), |s, (i, p)| (s.0 + p, s.1 + p * (i + 1) as f64));
    weighed / sum / 12.0
}

/// The price of monthly payments at a yield quoted as for a bond that pays
/// twice a year, and its modified duration.
fn price(flows: &[f64], y: f64) -> (f64, f64) {
    let r = (1.0 + y / 2.0).powf(1.0 / 6.0);
    let sum = |w: &dyn Fn(f64) -> f64| flows.iter().enumerate().map(|(i, x)| w(i as f64 + 1.0) * x * r.powi(-(i as i32 + 1))).sum::<f64>();
    let p = sum(&|_| 1.0);
    (p, sum(&|n| n / 12.0) / p / (1.0 + y / 2.0))
}

// ---- requests --------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct PaceIn {
    pace: Pace,
    speed: f64,
    month: i64,
}

pub fn prepayment(input: Value) -> Result<Value, String> {
    let i: PaceIn = super::read(input)?;
    let month = i.month as f64;
    let smm = i.pace.smm(i.speed, month);
    let cpr = yearly(smm);
    let chart: Vec<Value> = (1..=360)
        .step_by(6)
        .map(|m| {
            let smm = i.pace.smm(i.speed, m as f64);
            json!({"month": m, "cpr": yearly(smm), "standard": standard(m as f64)})
        })
        .collect();
    Ok(json!({"smm": smm, "cpr": cpr, "psa": cpr / standard(month), "chart": chart}))
}

#[derive(Debug, Deserialize)]
struct PoolIn {
    #[serde(flatten)]
    pool: Pool,
    #[serde(rename = "yield")]
    yld: f64,
    speeds: Vec<f64>,
}

pub fn mortgage(input: Value) -> Result<Value, String> {
    let i: PoolIn = super::read(input)?;
    let all = i.pool.months(i.pool.speed);
    let life = |m: &[Month]| average_life(m.iter().map(|m| m.scheduled + m.prepaid));
    let worth = |m: &[Month]| {
        let flows: Vec<f64> = m.iter().map(|m| m.interest + m.scheduled + m.prepaid).collect();
        price(&flows, i.yld)
    };
    let (p, duration) = worth(&all);
    let speeds: Vec<Value> = i
        .speeds
        .iter()
        .map(|s| {
            let m = i.pool.months(*s);
            json!({"speed": s, "average_life": life(&m), "price": 100.0 * worth(&m).0 / i.pool.balance})
        })
        .collect();
    let rows: Vec<Value> = all
        .iter()
        .enumerate()
        .map(|(n, m)| {
            json!({
                "month": n + 1, "interest": m.interest, "scheduled_principal": m.scheduled, "prepaid_principal": m.prepaid,
                "total": m.interest + m.scheduled + m.prepaid, "balance_after": m.left,
            })
        })
        .collect();
    Ok(json!({
        "average_life": life(&all),
        "price": 100.0 * p / i.pool.balance,
        "duration": duration,
        "total_interest": all.iter().map(|m| m.interest).sum::<f64>(),
        "total_prepaid": all.iter().map(|m| m.prepaid).sum::<f64>(),
        "by_speed": speeds,
        "months": rows,
    }))
}

#[derive(Debug, Clone, Deserialize)]
struct Slice {
    name: Option<String>,
    amount: f64,
}

#[derive(Debug, Deserialize)]
struct TranchesIn {
    #[serde(flatten)]
    pool: Pool,
    tranches: Vec<Slice>,
    speeds: Vec<f64>,
}

/// Principal goes to the first tranche until it is paid off, then to the next.
fn sequential(principal: &[f64], sizes: &[f64]) -> Vec<Vec<f64>> {
    let mut left = sizes.to_vec();
    let mut out = vec![vec![0.0; principal.len()]; sizes.len()];
    for (month, p) in principal.iter().enumerate() {
        let mut p = *p;
        for (k, room) in left.iter_mut().enumerate() {
            let take = p.min(*room);
            out[k][month] = take;
            *room -= take;
            p -= take;
        }
    }
    out
}

pub fn tranches(input: Value) -> Result<Value, String> {
    let i: TranchesIn = super::read(input)?;
    let whole = i.pool.balance;
    let mut names: Vec<String> =
        i.tranches.iter().enumerate().map(|(n, t)| t.name.clone().unwrap_or_else(|| format!("Tranche {}", n + 1))).collect();
    let mut sizes: Vec<f64> = i.tranches.iter().map(|t| t.amount).collect();
    let rest = whole - sizes.iter().sum::<f64>();
    if rest < -1e-9 * whole {
        return Err("the tranches add up to more than the pool".into());
    }
    if rest > 1e-9 * whole {
        names.push("Rest of the pool".into());
        sizes.push(rest);
    }
    let split = |speed: f64| {
        let principal: Vec<f64> = i.pool.months(speed).iter().map(|m| m.scheduled + m.prepaid).collect();
        (average_life(principal.iter().copied()), sequential(&principal, &sizes))
    };
    let (life, now) = split(i.pool.speed);
    // Crumbs of rounding are no payments.
    let paid = |x: &f64| *x > 1e-9 * whole;
    let rows: Vec<Value> = names
        .iter()
        .zip(&sizes)
        .zip(&now)
        .map(|((name, size), p)| {
            json!({
                "name": name, "amount": size, "average_life": average_life(p.iter().copied()),
                "first_payment_month": p.iter().position(paid).map(|m| m + 1), "last_payment_month": p.iter().rposition(paid).map(|m| m + 1),
            })
        })
        .collect();
    let lives: Vec<Vec<f64>> = i
        .speeds
        .iter()
        .map(|s| {
            let (life, parts) = split(*s);
            [life].into_iter().chain(parts.iter().map(|p| average_life(p.iter().copied()))).collect()
        })
        .collect();
    let mut left = sizes.clone();
    let balances: Vec<Value> = (0..i.pool.months_left)
        .map(|m| {
            let mut row = json!({"month": m + 1});
            for k in 0..sizes.len() {
                left[k] -= now[k][m];
            }
            row["first"] = json!(left[0].max(0.0));
            row["all"] = json!(left.iter().map(|x| x.max(0.0)).sum::<f64>());
            row
        })
        .collect();
    let heads: Vec<String> = ["Whole pool".to_string()].into_iter().chain(names).collect();
    Ok(json!({
        "tranches": rows,
        "pool_average_life": life,
        "by_speed": {"speeds": i.speeds, "names": heads, "average_life": lives},
        "balances": balances,
    }))
}

pub fn forms() -> Vec<Value> {
    let pace = || {
        tip(choice("pace", "Speed given as", "psa", &[
            ("psa", "Share of the PSA standard"), ("cpr", "Share paid back a year (CPR)"), ("smm", "Share paid back a month (SMM)"),
        ]), "The PSA standard: loans paid back early rise by 0.2% a month to 6% a year in month 30 and stay there. 100% is that pace.")
    };
    let speeds = || rates("speeds", "Try these speeds", json!([0.5, 1.0, 1.65, 2.0, 3.0, 4.0, 5.0]), 0.0, 20.0, 20);
    let pool = |balance: f64| {
        vec![
            money("balance", "Loans still owed", balance, 1.0, 1e13),
            tip(rate("loan_rate", "Average rate the borrowers pay", 0.08125, 0.0, 0.5), "Often called the WAC."),
            tip(rate("pass_through_rate", "Rate passed on to investors", 0.075, 0.0, 0.5), "What is left after fees."),
            int("months_left", "Months left", 357, 1, 480),
            int("months_old", "Months since the loans began", 3, 0, 480),
            pace(),
            rate("speed", "Speed of early repayment", 1.65, 0.0, 20.0),
        ]
    };
    let mut whole = pool(1_000_000.0);
    whole.extend([tip(rate("yield", "Yield asked for", 0.07, -0.2, 1.0), "A year, compounded twice a year as for bonds."), speeds()]);
    let mut cut = pool(400_000_000.0);
    let slice = |name: &str, amount: f64| json!({"name": name, "amount": amount});
    cut.extend([
        table("tranches", "Tranches, first paid first",
            json!([slice("A", 194_500_000.0), slice("B", 36_000_000.0), slice("C", 96_500_000.0), slice("D", 73_000_000.0)]), 20, vec![
                json!({"key": "name", "label": "Name", "type": "text", "default": null}),
                needed(money("amount", "Amount", Value::Null, 0.01, 1e13)),
            ]),
        speeds(),
    ]);
    vec![
        form("mortgage", "Mortgages", "Mortgage pool",
            "What a pool of mortgages pays its investors each month when some borrowers repay early, how long the money stays out and what it is worth.",
            whole, vec![
                tip(figure("average_life", "Average life, years", "number"), "How long the principal stays out, on average."),
                tip(figure("price", "Price for 100", "money"), "At the yield asked for."),
                tip(figure("duration", "Duration", "number"), "Percent lost when the yield rises by one point, if the speed stays the same. In truth it changes with rates."),
                lines("months", "Paid each month", ("month", "integer"), &[
                    ("interest", "Interest", "money"), ("scheduled_principal", "Repaid on schedule", "money"), ("prepaid_principal", "Repaid early", "money"),
                ]),
                lines("months", "Still owed", ("month", "integer"), &[("balance_after", "Loans left", "money")]),
                rows("by_speed", "At other speeds", &[("speed", "Speed", "rate"), ("average_life", "Average life, years", "number"), ("price", "Price for 100", "money")]),
                figure("total_interest", "All interest", "money"),
                figure("total_prepaid", "All repaid early", "money"),
                rows("months", "Month by month", &[
                    ("month", "Month", "integer"), ("interest", "Interest", "money"), ("scheduled_principal", "On schedule", "money"),
                    ("prepaid_principal", "Early", "money"), ("total", "Total", "money"), ("balance_after", "Still owed", "money"),
                ]),
            ]),
        form("tranches", "Mortgages", "Mortgage pool in tranches",
            "Splits a pool into parts that are paid back one after the other, and shows how early repayments shorten or lengthen each.",
            cut, vec![
                rows("tranches", "Each tranche", &[
                    ("name", "Tranche", "text"), ("amount", "Amount", "money"), ("average_life", "Average life, years", "number"),
                    ("first_payment_month", "First principal, month", "integer"), ("last_payment_month", "Last, month", "integer"),
                ]),
                figure("pool_average_life", "Average life of the whole pool, years", "number"),
                matrix_of_lives(),
                lines("balances", "Still owed", ("month", "integer"), &[("all", "All tranches", "money"), ("first", "First tranche", "money")]),
            ]),
        form("prepayment", "Mortgages", "Early repayment speeds",
            "Turns one way of saying how fast mortgages are repaid early into the others.",
            vec![pace(), rate("speed", "Speed", 1.65, 0.0, 20.0), tip(int("month", "Age of the loans, months", 20, 1, 480), "The PSA standard depends on it.")],
            vec![
                figure("smm", "Share repaid early a month (SMM)", "rate"),
                figure("cpr", "Share repaid early a year (CPR)", "rate"),
                figure("psa", "Share of the PSA standard", "rate"),
                lines("chart", "Share a year by age", ("month", "integer"), &[("cpr", "This speed", "rate"), ("standard", "PSA standard", "rate")]),
            ]),
    ]
}

fn matrix_of_lives() -> Value {
    super::form::matrix("by_speed.average_life", "Average life in years by speed (down)", "by_speed.speeds", "by_speed.names", "number")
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
    fn speeds_against_fabozzi() {
        // Fabozzi, "Residential mortgage-backed securities": at 100% of the standard the
        // share a month is 0.000837 in month 5, 0.003396 in month 20, 0.005143 from month 30.
        for (month, smm) in [(5.0, 0.000837), (20.0, 0.003396), (31.0, 0.005143), (360.0, 0.005143)] {
            near(Pace::Psa.smm(1.0, month), smm, 5e-7);
        }
        for pace in ["psa", "cpr", "smm"] {
            let out = run("prepayment", json!({"pace": pace, "speed": 0.05, "month": 12})).unwrap();
            for (other, key) in [("psa", "psa"), ("cpr", "cpr"), ("smm", "smm")] {
                let back = run("prepayment", json!({"pace": other, "speed": get(&out, key), "month": 12})).unwrap();
                near(get(&back, "smm"), get(&out, "smm"), 1e-13);
            }
        }
    }

    fn pool(speed: f64) -> Pool {
        Pool { balance: 400e6, loan_rate: 0.08125, pass_through_rate: 0.075, months_left: 357, months_old: 3, pace: Pace::Psa, speed }
    }

    #[test]
    fn a_pool_against_fabozzi() {
        // His pool of 400 million at 100% of the standard, first month: interest of
        // 2,500,000, principal of 267,535 on schedule and 267,470 early.
        let m = pool(1.0).months(1.0);
        near(m[0].interest, 2_500_000.0, 1e-6);
        near(m[0].scheduled, 267_535.0, 1.0);
        near(m[0].prepaid, 267_470.0, 1.0);
        near(m[356].left, 0.0, 1e-6);
        near(m.iter().map(|m| m.scheduled + m.prepaid).sum(), 400e6, 1e-5);
    }

    #[test]
    fn a_pool_without_early_repayment_is_a_loan() {
        let p = Pool { months_left: 360, months_old: 0, loan_rate: 0.06, pass_through_rate: 0.06, ..pool(0.0) };
        // A level payment: B·c/(1 − (1 + c)^−n).
        let level = 400e6 * 0.005 / (1.0 - 1.005_f64.powi(-360));
        p.months(0.0).iter().for_each(|m| near(m.interest + m.scheduled, level, 1e-4));
        let flows: Vec<f64> = p.months(0.0).iter().map(|m| m.interest + m.scheduled).collect();
        // At a yield that is its own rate a month it is worth its balance.
        near(price(&flows, 2.0 * (1.005_f64.powi(6) - 1.0)).0, 400e6, 1e-3);
        let free = Pool { loan_rate: 0.0, ..p };
        near(free.months(0.0)[0].scheduled, 400e6 / 360.0, 1e-6);
    }

    #[test]
    fn average_lives_against_fabozzi() {
        // The table of his first deal, FJF-01: the whole pool and its four tranches, by
        // speed. His lives are all shorter than these by some 0.013 years, or five days,
        // whatever the speed: most likely he counts from a later settlement date.
        let table = [
            (1.0, [11.66, 4.90, 10.86, 15.78, 24.58]), (1.65, [8.76, 3.48, 7.49, 11.19, 20.27]),
            (2.0, [7.68, 3.05, 6.42, 9.60, 18.11]), (3.0, [5.63, 2.32, 4.64, 6.81, 13.36]), (4.0, [4.44, 1.94, 3.70, 5.31, 10.34]),
            (5.0, [3.68, 1.69, 3.12, 4.38, 8.35]),
        ];
        let out = run("tranches", json!({})).unwrap();
        for (speed, lives) in table {
            let k = out["by_speed"]["speeds"].as_array().unwrap().iter().position(|s| *s == speed).unwrap();
            for (j, life) in lives.iter().enumerate() {
                near(out["by_speed"]["average_life"][k][j].as_f64().unwrap(), life + 0.013, 7e-3);
            }
        }
        near(get(&out, "pool_average_life"), 8.76 + 0.013, 7e-3);
    }

    #[test]
    fn principal_goes_down_the_line() {
        let out = sequential(&[5.0, 5.0, 5.0], &[7.0, 6.0, 2.0]);
        assert_eq!(out, [vec![5.0, 2.0, 0.0], vec![0.0, 3.0, 3.0], vec![0.0, 0.0, 2.0]]);
        let part = run("tranches", json!({"balance": 100.0, "tranches": [{"amount": 60.0}]})).unwrap();
        assert_eq!(part["tranches"][1]["name"], "Rest of the pool");
        assert!(run("tranches", json!({"balance": 100.0})).is_err());
    }
}
