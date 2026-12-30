//! A leveraged buyout: who pays for it, how the debt comes down, and what the
//! buyers earn.

use super::tool::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const TRANCHES: &[Field] = &[
    text("name", "Loan"),
    number("turns", "Size, in years of EBITDA", 0.0, 50.0),
    rate("rate", "Interest rate", 0.0, 0.5),
    rate("amortisation", "Paid back each year, of the first amount", 0.0, 1.0),
    flag("sweep", "Takes spare cash").blank(1.0),
    rate("added_interest", "Interest added to the loan instead of paid", 0.0, 0.5),
];

pub const TOOLS: &[Tool] = &[Tool {
    name: "lbo",
    label: "Leveraged buyout",
    group: "Deals",
    about: "Buys a company mostly with debt, lets its cash pay the loans down, sells it again, and shows what the buyers earn and why.",
    source: "Rosenbaum and Pearl, Investment Banking; interest on average balances solved by repeating the year until it settles",
    fields: &[
        amount("revenue", "Revenue, last year"),
        amount("ebitda", "EBITDA, last year").about("Profit before interest, tax, depreciation and amortisation: roughly the cash the business makes."),
        number("entry_multiple", "Price, in years of EBITDA", 0.0, 1_000.0),
        number("exit_multiple", "Selling price, in years of EBITDA", 0.0, 1_000.0),
        YEARS.called("Years until the sale"),
        rates("growth", "Revenue growth, by year (the last carries on)", -0.99, 10.0),
        rates("margin", "EBITDA margin, by year (the last carries on)", -5.0, 1.0),
        rate("depreciation", "Depreciation, of revenue", 0.0, 1.0),
        rate("capex", "Capital spending, of revenue", 0.0, 5.0),
        rate("working_capital", "Working capital, of added revenue", -2.0, 5.0),
        rate("tax", "Tax rate", 0.0, 0.9),
        table("tranches", "Loans, the first to be paid back first", 0, 20, TRANCHES),
        rate("sweep", "Spare cash used to pay loans back early", 0.0, 1.0).about("Known as the cash sweep."),
        flag("average_interest", "Interest on the average balance of the year"),
        amount("minimum_cash", "Cash the business keeps"),
        rate("cash_rate", "Interest earned on cash", 0.0, 0.5),
        amount("credit_line", "Credit line for a bad year, at most"),
        rate("credit_line_rate", "Its interest rate", 0.0, 0.5),
        rate("deal_fees", "Deal fees, of the price", 0.0, 0.5),
        rate("loan_fees", "Loan fees, of the loans", 0.0, 0.5),
        rate("exit_costs", "Costs of the sale, of the price", 0.0, 0.5),
        money("net_assets", "Working capital and plant at the start").about("Only for the balance sheets: the price above it is goodwill."),
        number("multiple_step", "Table: step of the selling price", 0.01, 50.0),
        number("turns_step", "Table: step of the debt", 0.01, 10.0),
    ],
    outputs: || {
        const LINES: &[(&str, &str, &str)] = &[("debt", "Debt", "money"), ("ebitda", "EBITDA", "money"), ("cash", "Cash", "money")];
        const ITEMS: &[(&str, &str, &str)] = &[("item", "Item", "text"), ("amount", "Amount", "money"), ("share", "Share", "rate")];
        vec![
            out::told("irr", "Return a year", "rate", "The yearly return on the buyers' own money: the internal rate of return."),
            out::told("multiple_of_money", "Money back for each one put in", "number", "What the buyers get at the sale over what they paid."),
            out::one("gain", "Gain of the buyers", "money"),
            out::bars("where_it_came_from", "Where the gain came from", "what", "amount", "money"),
            out::table("sources", "Where the money comes from", &[("item", "Source", "text"), ("amount", "Amount", "money"), ("share", "Share", "rate"), ("turns", "Years of EBITDA", "number")]),
            out::table("uses", "What it is spent on", ITEMS),
            out::one("total_sources", "All sources", "money"),
            out::one("total_uses", "All uses", "money"),
            out::lines("years", "Debt, profit and cash", ("year", "integer"), LINES),
            out::table("years", "Year by year", &[
                ("year", "Year", "integer"), ("revenue", "Revenue", "money"), ("ebitda", "EBITDA", "money"),
                ("depreciation", "Depreciation", "money"),
                ("loan_fees_written_off", "Loan fees written off", "money"),
                ("interest_paid", "Interest paid", "money"),
                ("interest_added_to_loans", "Interest added to loans", "money"),
                ("interest_earned", "Interest earned", "money"), ("tax", "Tax", "money"),
                ("net_income", "Net income", "money"), ("capital_spending", "Capital spending", "money"),
                ("added_working_capital", "Added working capital", "money"),
                ("cash_before_loans", "Cash for the loans", "money"), ("paid_back", "Paid back", "money"),
                ("credit_line", "Credit line", "money"), ("cash", "Cash", "money"), ("debt", "Debt", "money"),
                ("debt_to_ebitda", "Debt in years of EBITDA", "number"),
                ("interest_cover", "EBITDA over interest", "number"),
            ]),
            out::table("loans", "Each loan", &[
                ("name", "Loan", "text"), ("year", "Year", "integer"), ("opening", "Owed at the start", "money"),
                ("due", "Due", "money"), ("paid_early", "Paid early", "money"),
                ("interest_added", "Interest added", "money"), ("interest_paid", "Interest paid", "money"),
                ("closing", "Owed at the end", "money"),
            ]),
            out::one("exit.price", "Selling price", "money"),
            out::one("exit.costs", "Costs of the sale", "money"),
            out::one("exit.debt", "Debt paid off at the sale", "money"),
            out::one("exit.to_the_buyers", "Left for the buyers", "money"),
            out::told("exit.short", "Debt the sale does not cover", "money", "What the lenders lose."),
            out::table("by_exit_year", "If sold earlier", &[("year", "Sold after year", "integer"), ("irr", "Return a year", "rate"), ("multiple_of_money", "Money back for each one", "number")]),
            out::grid("irr_table", "Return a year by selling price (down) and debt (across), in years of EBITDA", "rate"),
            out::grid("multiple_table", "Money back for each one, by the same", "number"),
            out::table("balance_sheets", "Balance sheets", &[
                ("year", "Year", "integer"), ("cash", "Cash", "money"),
                ("net_assets", "Working capital and plant", "money"), ("goodwill", "Goodwill", "money"),
                ("loan_fees_to_write_off", "Loan fees to write off", "money"), ("total_assets", "All assets", "money"),
                ("debt", "Debt", "money"), ("equity", "Equity", "money"),
                ("debt_and_equity", "Debt and equity", "money"),
            ]),
        ]
    },
    defaults: || json!(Lbo::default()),
    run: |v, n| lbo(parse(v)?, n),
}];

#[derive(Serialize, Deserialize, Clone)]
struct Tranche {
    name: String,
    turns: f64,
    rate: f64,
    amortisation: f64,
    sweep: bool,
    added_interest: f64,
}

#[derive(Serialize, Deserialize, Clone)]
struct Lbo {
    revenue: f64,
    ebitda: f64,
    entry_multiple: f64,
    exit_multiple: f64,
    years: usize,
    growth: Vec<f64>,
    margin: Vec<f64>,
    depreciation: f64,
    capex: f64,
    working_capital: f64,
    tax: f64,
    tranches: Vec<Tranche>,
    sweep: f64,
    average_interest: bool,
    minimum_cash: f64,
    cash_rate: f64,
    credit_line: f64,
    credit_line_rate: f64,
    deal_fees: f64,
    loan_fees: f64,
    exit_costs: f64,
    net_assets: f64,
    multiple_step: f64,
    turns_step: f64,
}

impl Default for Lbo {
    fn default() -> Self {
        let t = |name: &str, turns, rate, amortisation, sweep, added_interest| Tranche {
            name: name.into(),
            turns,
            rate,
            amortisation,
            sweep,
            added_interest,
        };
        Self {
            revenue: 1_000.0,
            ebitda: 200.0,
            entry_multiple: 9.0,
            exit_multiple: 9.0,
            years: 5,
            growth: vec![0.06],
            margin: vec![0.205, 0.21, 0.215, 0.22],
            depreciation: 0.03,
            capex: 0.035,
            working_capital: 0.1,
            tax: 0.25,
            tranches: vec![
                t("Term loan", 3.0, 0.075, 0.05, true, 0.0),
                t("Senior notes", 1.5, 0.09, 0.0, false, 0.0),
                t("Mezzanine", 0.5, 0.08, 0.0, false, 0.04),
            ],
            sweep: 1.0,
            average_interest: true,
            minimum_cash: 25.0,
            cash_rate: 0.02,
            credit_line: 100.0,
            credit_line_rate: 0.07,
            deal_fees: 0.02,
            loan_fees: 0.02,
            exit_costs: 0.01,
            net_assets: 700.0,
            multiple_step: 1.0,
            turns_step: 0.5,
        }
    }
}

/// One loan in one year.
#[derive(Serialize, Clone, Copy, Default)]
struct Loan {
    opening: f64,
    due: f64,
    early: f64,
    added: f64,
    closing: f64,
    interest: f64,
}

struct Year {
    revenue: f64,
    ebitda: f64,
    depreciation: f64,
    fees: f64,
    interest: f64,
    added: f64,
    earned: f64,
    tax: f64,
    net_income: f64,
    spent: f64,
    working: f64,
    before_loans: f64,
    loans: Vec<Loan>,
    line: f64,
    cash: f64,
    net_assets: f64,
    fees_left: f64,
    equity: f64,
}

impl Year {
    fn debt(&self) -> f64 {
        self.line + self.loans.iter().map(|l| l.closing).sum::<f64>()
    }
}

struct Deal {
    price: f64,
    deal_fees: f64,
    loan_fees: f64,
    loans: Vec<f64>,
    sponsor: f64,
    years: Vec<Year>,
}

impl Lbo {
    fn deal(&self) -> Deal {
        let price = self.ebitda * self.entry_multiple;
        let loans: Vec<f64> = self.tranches.iter().map(|t| t.turns * self.ebitda).collect();
        let debt: f64 = loans.iter().sum();
        let (deal_fees, loan_fees) = (price * self.deal_fees, debt * self.loan_fees);
        let sponsor = price + deal_fees + loan_fees + self.minimum_cash - debt;
        let mut d = Deal { price, deal_fees, loan_fees, loans, sponsor, years: Vec::with_capacity(self.years) };
        for t in 0..self.years {
            let y = self.year(t, &d);
            d.years.push(y);
        }
        d
    }

    /// One year. Interest depends on what is paid back in the year, that on the
    /// cash of the year, and that on the interest: so the year is worked again
    /// until nothing moves. A round changes interest by at most half the rate
    /// of what it was off by, so a few are enough.
    fn year(&self, t: usize, d: &Deal) -> Year {
        let past = d.years.last();
        let before = past.map_or(self.revenue, |y| y.revenue);
        let revenue = before * (1.0 + at(&self.growth, t));
        let ebitda = revenue * at(&self.margin, t);
        let (depreciation, spent) = (revenue * self.depreciation, revenue * self.capex);
        let working = (revenue - before) * self.working_capital;
        let fees = d.loan_fees / self.years as f64;
        let open: Vec<f64> = past.map_or(d.loans.clone(), |y| y.loans.iter().map(|l| l.closing).collect());
        let (line, cash) = past.map_or((0.0, self.minimum_cash), |y| (y.line, y.cash));
        let mut y = Year {
            revenue,
            ebitda,
            depreciation,
            fees,
            interest: 0.0,
            added: open.iter().zip(&self.tranches).map(|(o, t)| o * t.added_interest).sum(),
            earned: 0.0,
            tax: 0.0,
            net_income: 0.0,
            spent,
            working,
            before_loans: 0.0,
            loans: vec![Loan::default(); open.len()],
            line,
            cash,
            net_assets: past.map_or(self.net_assets, |y| y.net_assets) + spent - depreciation + working,
            fees_left: past.map_or(d.loan_fees, |y| y.fees_left) - fees,
            equity: 0.0,
        };
        y.interest =
            open.iter().zip(&self.tranches).map(|(o, t)| o * t.rate).sum::<f64>() + line * self.credit_line_rate;
        y.earned = cash.max(0.0) * self.cash_rate;
        for _ in 0..200 {
            let profit = y.ebitda - y.depreciation - y.fees - y.interest - y.added + y.earned;
            y.tax = (profit * self.tax).max(0.0);
            y.net_income = profit - y.tax;
            y.before_loans = y.net_income + y.depreciation + y.fees + y.added - y.spent - y.working;
            let mut spare = cash + y.before_loans - self.minimum_cash;
            for ((l, o), t) in y.loans.iter_mut().zip(&open).zip(&self.tranches) {
                // The first amount is the size at the start, whatever was added since.
                let first = t.turns * self.ebitda;
                *l = Loan {
                    opening: *o,
                    due: (first * t.amortisation).min(*o),
                    added: o * t.added_interest,
                    ..Loan::default()
                };
                spare -= l.due;
            }
            // Short of cash: the credit line pays, as far as it goes. Otherwise
            // it is the first to be paid back.
            let drawn = if spare < 0.0 { (-spare).min(self.credit_line - line) } else { -spare.min(line) };
            y.line = line + drawn;
            spare += drawn;
            let mut left = spare.max(0.0) * self.sweep;
            for (l, t) in y.loans.iter_mut().zip(&self.tranches) {
                if t.sweep {
                    l.early = left.min(l.opening - l.due);
                    left -= l.early;
                    spare -= l.early;
                }
                l.closing = l.opening + l.added - l.due - l.early;
            }
            y.cash = self.minimum_cash + spare;
            let on = |open: f64, close: f64| if self.average_interest { 0.5 * (open + close) } else { open };
            let mut interest = on(line, y.line) * self.credit_line_rate;
            for (l, t) in y.loans.iter_mut().zip(&self.tranches) {
                l.interest = on(l.opening, l.closing) * t.rate;
                interest += l.interest;
            }
            let earned = on(cash, y.cash).max(0.0) * self.cash_rate;
            let moved = (interest - y.interest).abs() + (earned - y.earned).abs();
            (y.interest, y.earned) = (interest, earned);
            if moved <= 1e-13 * (1.0 + interest.abs()) {
                break;
            }
        }
        // The deal's fees are a cost of the day it closes (IFRS 3).
        y.equity = past.map_or(d.sponsor - d.deal_fees, |y| y.equity) + y.net_income;
        y
    }

    /// What the buyers get if they sell at the end of that year.
    fn proceeds(&self, y: &Year, multiple: f64) -> f64 {
        y.ebitda * multiple * (1.0 - self.exit_costs) - y.debt() + y.cash
    }
}

/// Multiple of money and yearly return of one payment in and one out.
fn earned(paid: f64, back: f64, years: usize) -> (Option<f64>, Option<f64>) {
    if paid <= 0.0 {
        return (None, None);
    }
    let times = back.max(0.0) / paid;
    (Some(times), (times > 0.0).then(|| times.powf(1.0 / years as f64) - 1.0))
}

fn lbo(i: Lbo, notes: &mut Notes) -> Answer {
    let d = i.deal();
    let (Some(last), debt) = (d.years.last(), d.loans.iter().sum::<f64>()) else {
        return Err("The buyout needs at least one year.".into());
    };
    let exit = i.proceeds(last, i.exit_multiple);
    let (money_back, irr) = earned(d.sponsor, exit, i.years);
    notes.when(
        d.sponsor <= 0.0,
        "The loans pay for all of it, so no money of the buyers is at stake and there is no return on it.",
    );
    notes.when(
        d.sponsor > 0.0 && exit <= 0.0,
        "The debt is more than the sale brings in: the buyers lose all they paid, so there is no yearly return.",
    );
    if let Some(t) = d.years.iter().position(|y| y.cash < i.minimum_cash - 1e-6 * (1.0 + i.minimum_cash)) {
        notes.remark(true, format!("Cash falls short in year {} even with the credit line fully drawn: the business cannot carry this debt.", t + 1));
    }

    // Balance sheets, the day of the deal and each year end.
    let goodwill = d.price - i.net_assets;
    let sheet = |year: usize, cash: f64, assets: f64, fees: f64, debt: f64, equity: f64| {
        json!({
            "year": year, "cash": cash, "net_assets": assets, "goodwill": goodwill, "loan_fees_to_write_off": fees,
            "total_assets": cash + assets + goodwill + fees, "debt": debt, "equity": equity,
            "debt_and_equity": debt + equity,
        })
    };
    let mut sheets = vec![sheet(0, i.minimum_cash, i.net_assets, d.loan_fees, debt, d.sponsor - d.deal_fees)];
    sheets.extend(
        d.years.iter().enumerate().map(|(t, y)| sheet(t + 1, y.cash, y.net_assets, y.fees_left, y.debt(), y.equity)),
    );

    let years: Vec<Value> = d
        .years
        .iter()
        .enumerate()
        .map(|(t, y)| {
            let mut row = json!({
                "year": t + 1, "revenue": y.revenue, "ebitda": y.ebitda, "depreciation": y.depreciation,
                "loan_fees_written_off": y.fees,
                "interest_paid": y.interest, "interest_added_to_loans": y.added, "interest_earned": y.earned,
                "tax": y.tax, "net_income": y.net_income,
                "capital_spending": y.spent, "added_working_capital": y.working, "cash_before_loans": y.before_loans,
                "paid_back": y.loans.iter().map(|l| l.due + l.early).sum::<f64>(), "credit_line": y.line,
                "cash": y.cash, "debt": y.debt(),
            });
            // Left out, not empty, where there is nothing to divide by.
            if y.ebitda > 0.0 {
                row["debt_to_ebitda"] = json!(y.debt() / y.ebitda);
                if y.interest > 0.0 {
                    row["interest_cover"] = json!(y.ebitda / y.interest);
                }
            }
            row
        })
        .collect();

    // What made the money. Each line holds the later ones still, so they add up.
    let margin = i.ebitda / i.revenue;
    let price_out = last.ebitda * i.exit_multiple;
    let split = [
        ("Growth of sales", (last.revenue - i.revenue) * margin * i.entry_multiple),
        ("Better margin", (last.ebitda - last.revenue * margin) * i.entry_multiple),
        ("Higher selling multiple", (i.exit_multiple - i.entry_multiple) * last.ebitda),
        ("Debt paid down and cash kept", (debt - i.minimum_cash) - (last.debt() - last.cash)),
        ("Fees and costs", -(d.deal_fees + d.loan_fees + price_out * i.exit_costs)),
    ];
    notes.when(i.revenue == 0.0, "Without revenue the growth of sales and the margin cannot be told apart.");
    let gain = exit - d.sponsor;

    let total = d.sponsor + debt;
    let share = |x: f64| if total > 0.0 { x / total } else { 0.0 };
    let uses: Vec<Value> = [
        ("Price of the company", d.price),
        ("Deal fees", d.deal_fees),
        ("Loan fees", d.loan_fees),
        ("Cash for the business", i.minimum_cash),
    ]
    .iter()
    .map(|(item, x)| json!({"item": item, "amount": x, "share": share(*x)}))
    .collect();
    let mut sources: Vec<Value> = i
        .tranches
        .iter()
        .zip(&d.loans)
        .map(|(t, l)| json!({"item": t.name, "amount": l, "share": share(*l), "turns": t.turns}))
        .collect();
    sources.push(json!({"item": "Buyers' own money", "amount": d.sponsor, "share": share(d.sponsor), "turns": if i.ebitda > 0.0 { d.sponsor / i.ebitda } else { 0.0 }}));

    let multiples: Vec<f64> = around(i.exit_multiple, i.multiple_step, 2).into_iter().filter(|m| *m >= 0.0).collect();
    let all: f64 = i.tranches.iter().map(|t| t.turns).sum();
    let turns: Vec<f64> =
        around(all, i.turns_step, 2).into_iter().filter(|x| *x >= 0.0 && (all > 0.0 || *x == 0.0)).collect();
    // The deal changes only with the debt, so it is worked once for each column.
    let scaled: Vec<Lbo> = turns
        .iter()
        .map(|x| {
            let mut other = i.clone();
            other.tranches.iter_mut().for_each(|t| t.turns *= if all > 0.0 { x / all } else { 1.0 });
            other
        })
        .collect();
    let deals: Vec<Deal> = scaled.iter().map(Lbo::deal).collect();
    let table = |irr: bool| {
        grid((times, times), &multiples, &turns, |m, x| {
            let k = turns.iter().position(|t| *t == x)?;
            let e = earned(deals[k].sponsor, scaled[k].proceeds(deals[k].years.last()?, m), i.years);
            if irr {
                e.1
            } else {
                e.0
            }
        })
    };
    let earlier: Vec<_> =
        d.years.iter().enumerate().map(|(t, y)| earned(d.sponsor, i.proceeds(y, i.exit_multiple), t + 1)).collect();
    notes.when(
        d.sponsor > 0.0 && earlier.iter().any(|e| e.1.is_none()),
        "Sold in some of the years the company would not cover its debt, so there is no return for them.",
    );
    let (by_return, by_multiple) = (table(true), table(false));
    notes.when(
        by_return["values"]
            .as_array()
            .is_some_and(|r| r.iter().filter_map(Value::as_array).flatten().any(Value::is_null)),
        "Table entries are empty where the buyers put in nothing or lose everything.",
    );

    Ok(json!({
        "irr": irr,
        "multiple_of_money": money_back,
        "uses": uses,
        "sources": sources,
        "total_uses": d.price + d.deal_fees + d.loan_fees + i.minimum_cash,
        "total_sources": total,
        "years": years,
        "loans": i.tranches.iter().enumerate().flat_map(|(k, t)| d.years.iter().enumerate().map(move |(n, y)| {
            let l = y.loans[k];
            json!({
                "name": t.name, "year": n + 1, "opening": l.opening, "due": l.due, "paid_early": l.early,
                "interest_added": l.added, "interest_paid": l.interest,
                "closing": l.closing,
            })
        })).collect::<Vec<_>>(),
        "balance_sheets": sheets,
        "exit": {
            "ebitda": last.ebitda, "multiple": i.exit_multiple, "price": price_out, "costs": price_out * i.exit_costs,
            "debt": last.debt(), "cash": last.cash, "to_the_buyers": exit.max(0.0), "short": (-exit).max(0.0),
        },
        "gain": gain,
        "where_it_came_from": split.iter().map(|(what, x)| json!({"what": what, "amount": x, "share": if gain == 0.0 { 0.0 } else { x / gain }})).collect::<Vec<_>>(),
        "by_exit_year": earlier.iter().enumerate().map(|(t, e)| json!({"year": t + 1, "multiple_of_money": e.0, "irr": e.1})).collect::<Vec<_>>(),
        "irr_table": by_return,
        "multiple_table": by_multiple,
    }))
}

#[cfg(test)]
mod tests {
    use super::super::run;
    use super::super::tests::{close, get, near};
    use super::*;

    fn rows<'a>(v: &'a Value, k: &str) -> &'a Vec<Value> {
        v[k].as_array().unwrap()
    }

    /// 100 of EBITDA bought at 5 and sold at 5 after two years: no growth, tax,
    /// spending or fees, one loan of 300 at 10%.
    fn plain(average: bool) -> Value {
        json!({
            "revenue": 1000, "ebitda": 100, "entry_multiple": 5, "exit_multiple": 5, "years": 2, "growth": [0],
            "margin": [0.1],
            "depreciation": 0, "capex": 0, "working_capital": 0, "tax": 0, "sweep": 1, "average_interest": average,
            "minimum_cash": 0, "cash_rate": 0,
            "deal_fees": 0, "loan_fees": 0, "exit_costs": 0, "net_assets": 0,
            "tranches": [{"name": "Loan", "turns": 3, "rate": 0.1, "amortisation": 0.1, "sweep": true}],
        })
    }

    #[test]
    fn two_years_by_hand() {
        // Interest on the opening balance: 30, so 70 goes to the loan: 230.
        // Then 23, so 77: 153. Sold for 500: 347 to buyers who put in 200.
        let v = run("lbo", plain(false)).unwrap();
        close(&rows(&v, "years")[0], "debt", 230.0, 1e-9);
        close(&rows(&v, "years")[1], "debt", 153.0, 1e-9);
        close(&v, "multiple_of_money", 347.0 / 200.0, 1e-12);
        close(&v, "irr", (347.0_f64 / 200.0).sqrt() - 1.0, 1e-12);
        // On the average balance the year solves itself: closing c = 300 −
        // (100 − 0.1·(300 + c)/2), so c·0.95 = 215 and c = 226.3158.
        let v = run("lbo", plain(true)).unwrap();
        let c = 215.0 / 0.95;
        close(&rows(&v, "years")[0], "debt", c, 1e-9);
        close(&rows(&v, "years")[1], "debt", (c * 1.05 - 100.0) / 0.95, 1e-9);
    }

    #[test]
    fn everything_balances() {
        let bad_year = json!({"growth": [-0.3, 0.1], "margin": [0.05, 0.2], "credit_line": 60});
        let short = json!({"growth": [-0.5], "margin": [0.02], "credit_line": 10});
        for input in [
            json!({}),
            bad_year,
            short,
            json!({"sweep": 0.4, "tax": 0.4}),
            json!({"tranches": []}),
            json!({"years": 50}),
        ] {
            let v = run("lbo", input).unwrap();
            let sum = |k: &str| rows(&v, k).iter().map(|r| get(r, "amount")).sum::<f64>();
            near(sum("uses"), sum("sources"), 1e-9);
            near(get(&v, "total_uses"), get(&v, "total_sources"), 1e-9);
            for s in rows(&v, "balance_sheets") {
                let size = 1.0 + get(s, "total_assets").abs();
                near(get(s, "total_assets") / size, get(s, "debt_and_equity") / size, 1e-10);
            }
            near(sum("where_it_came_from"), get(&v, "gain"), 1e-7 * (1.0 + get(&v, "gain").abs()));
            for l in rows(&v, "loans") {
                near(
                    get(l, "opening") + get(l, "interest_added") - get(l, "due") - get(l, "paid_early"),
                    get(l, "closing"),
                    1e-9,
                );
                assert!(get(l, "closing") >= -1e-9, "{l}");
            }
            for w in rows(&v, "loans").windows(2).filter(|w| w[0]["name"] == w[1]["name"]) {
                near(get(&w[0], "closing"), get(&w[1], "opening"), 0.0);
            }
            // The interest shown is the interest on the balances shown.
            for (t, y) in rows(&v, "years").iter().enumerate() {
                let loans: f64 =
                    rows(&v, "loans").iter().filter(|l| l["year"] == t + 1).map(|l| get(l, "interest_paid")).sum();
                let line = |t: usize| get(&rows(&v, "years")[t], "credit_line");
                let line = 0.07 * 0.5 * (if t > 0 { line(t - 1) } else { 0.0 } + line(t));
                near(loans + line, get(y, "interest_paid"), 1e-9);
            }
        }
    }

    #[test]
    fn the_return_brings_the_money_to_nothing() {
        let v = run("lbo", json!({})).unwrap();
        let (paid, back) = (get(rows(&v, "sources").last().unwrap(), "amount"), get(&v["exit"], "to_the_buyers"));
        let r = get(&v, "irr");
        near(back / (1.0 + r).powi(5), paid, 1e-8);
        close(&v, "irr", irr(&[(0.0, -paid), (5.0, back)]).unwrap(), 1e-10);
        // The middle of the tables, and the last exit year, are the deal itself.
        near(v["irr_table"]["values"][2][2].as_f64().unwrap(), r, 1e-12);
        near(get(&rows(&v, "by_exit_year")[4], "irr"), r, 1e-12);
        // More debt at the same prices, and a higher selling price, earn more.
        let t = |r: usize, c: usize| v["irr_table"]["values"][r][c].as_f64().unwrap();
        assert!(t(2, 3) > t(2, 1) && t(3, 2) > t(1, 2));
    }

    #[test]
    fn deals_without_a_return() {
        let all = json!({"tranches": [{"name": "Loan", "turns": 20, "rate": 0.1}]});
        let v = run("lbo", all).unwrap();
        assert!(v["irr"].is_null() && v["note"].as_str().unwrap().contains("no money of the buyers"));
        let v = run("lbo", json!({"exit_multiple": 0.5})).unwrap();
        assert!(
            v["irr"].is_null()
                && get(&v, "multiple_of_money") == 0.0
                && v["note"].as_str().unwrap().contains("lose all")
        );
        assert!(run("lbo", json!({"tranches": vec![json!({"name": "x"}); 21]})).unwrap_err().contains("20"));
        assert!(run("lbo", json!({"years": 51})).is_err());
    }
}
