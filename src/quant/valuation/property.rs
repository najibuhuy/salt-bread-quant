//! A building that is let, and the loan that pays for it.

use super::super::math;
use super::tool::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const TOOLS: &[Tool] = &[
    Tool {
        name: "property",
        label: "Rental property",
        group: "Property and funds",
        about: "Follows a let building year by year: rent, costs, loan and sale, and what the money put in earns, before tax.",
        source: "Geltner, Miller, Clayton and Eichholtz, Commercial Real Estate Analysis and Investments",
        fields: &[
            price("price", "Price"),
            rate("buying_costs", "Costs of buying, of the price", 0.0, 0.5),
            amount("rent", "Rent a year when fully let"),
            amount("other_income", "Other income a year"),
            rate("vacancy", "Part that stands empty", 0.0, 1.0),
            amount("expenses", "Running costs a year"),
            amount("reserves", "Put aside for repairs a year"),
            rate("rent_growth", "Growth of rent and other income", -0.5, 0.5),
            rate("expense_growth", "Growth of costs", -0.5, 0.5),
            rate("loan_to_value", "Loan, of the price", 0.0, 1.0),
            rate("interest", "Interest rate", 0.0, 1.0),
            whole("loan_years", "Years over which the loan is paid back", 1.0, 50.0),
            whole("interest_only", "Years of interest only at first", 0.0, 50.0),
            YEARS.called("Years until the sale"),
            rate("exit_cap_rate", "Yield the buyer will ask", 0.001, 1.0).about("The cap rate at the sale: the next year's income over the price."),
            rate("selling_costs", "Costs of selling, of the price", 0.0, 0.5),
            rate("discount_rate", "Discount rate", -0.5, 2.0),
        ],
        outputs: || {
            vec![
                out::told("irr", "Return a year", "rate", "The yearly return on your own money, with the loan: the internal rate of return."),
                out::told("irr_without_loan", "Return a year without the loan", "rate", "What the building earns by itself. The loan helps when the return with it is higher."),
                out::told("net_present_value", "Worth more than it costs by", "money", "All cash flows discounted to today, less the money put in."),
                out::one("multiple_of_money", "Money back for each one put in", "number"),
                out::told("first_year.cap_rate", "Yield on the price", "rate", "Income of the first year before the loan, over the price: the cap rate."),
                out::told("first_year.cash_on_cash", "Cash on your own money, first year", "rate", "What is left after the loan is paid, over the money put in."),
                out::told("first_year.debt_service_coverage", "Income over loan payments", "number", "Lenders often ask for 1.2 or more."),
                out::one("first_year.net_operating_income", "Income of the first year, before the loan", "money"),
                out::one("first_year.cash_flow", "Cash left in the first year", "money"),
                out::told("first_year.break_even_occupancy", "Must be let to break even", "rate", "The part of the full rent that covers costs, reserves and the loan."),
                out::one("first_year.expense_ratio", "Running costs, of the rent received", "rate"),
                out::one("first_year.price_to_rent", "Price in years of rent", "number"),
                out::one("first_year.income_to_loan", "Income, of the loan", "rate"),
                out::one("money_put_in", "Your own money", "money"),
                out::one("loan", "Loan", "money"),
                out::lines("years", "Income, cash and loan", ("year", "integer"), &[("net_operating_income", "Income before the loan", "money"), ("cash_flow", "Cash left", "money")]),
                out::table("years", "Year by year", &[
                    ("year", "Year", "integer"), ("rent_and_other_income", "Rent when full", "money"),
                    ("stands_empty", "Stands empty", "money"), ("running_costs", "Running costs", "money"),
                    ("net_operating_income", "Income before the loan", "money"), ("reserves", "Put aside", "money"),
                    ("interest", "Interest", "money"), ("principal", "Paid back", "money"),
                    ("cash_flow", "Cash left", "money"), ("loan_left", "Loan left", "money"),
                    ("debt_service_coverage", "Income over loan payments", "number"),
                    ("cash_on_cash", "Cash on own money", "rate"),
                ]),
                out::one("sale.price", "Selling price", "money"),
                out::one("sale.income_of_the_next_year", "Income it is based on, of the year after", "money"),
                out::one("sale.costs", "Costs of selling", "money"),
                out::one("sale.loan_paid_off", "Loan paid off at the sale", "money"),
                out::one("sale.left", "Left of the sale", "money"),
                out::bars("cash_flows", "What goes in and comes out", "year", "amount", "money"),
            ]
        },
        defaults: || json!(Property::default()),
        run: |v, n| property(parse(v)?, n),
    },
    Tool {
        name: "loan",
        label: "Loan schedule",
        group: "Property and funds",
        about: "Splits each payment on a loan into interest and repayment, with a first stretch of interest only, extra payments and the true yearly cost.",
        source: "The level-payment annuity",
        fields: &[
            amount("amount", "Loan"),
            rate("rate", "Interest rate a year", 0.0, 2.0),
            YEARS.called("Years over which it is paid back"),
            whole("payments_per_year", "Payments a year", 1.0, 12.0),
            whole("interest_only", "Years of interest only at first", 0.0, 50.0),
            whole("due_after", "Years until the rest falls due (0: never early)", 0.0, 50.0),
            amount("extra", "Extra paid each time"),
            amount("fees", "Fees taken off at the start"),
        ],
        outputs: || {
            vec![
                out::one("payment", "Each payment", "money"),
                out::one("total_interest", "Interest in all", "money"),
                out::one("total_paid", "Paid in all, with the fees", "money"),
                out::one("number_of_payments", "Payments", "integer"),
                out::told("due_at_the_end", "Falls due at the end", "money", "What is left when the loan ends before it is paid back."),
                out::told("rate_with_fees", "Rate with the fees", "rate", "The yearly rate once the fees are counted as interest."),
                out::told("rate_with_fees_and_compounding", "The same, with interest on interest", "rate", "What the loan really costs a year."),
                out::one("rate_with_compounding", "Without the fees, with interest on interest", "rate"),
                out::lines("years", "Loan left at the end of each year", ("year", "integer"), &[("closing", "Loan left", "money")]),
                out::table("years", "Year by year", &[("year", "Year", "integer"), ("interest", "Interest", "money"), ("principal", "Paid back", "money"), ("paid", "Paid", "money"), ("closing", "Left", "money")]),
                out::table("payments", "Every payment", &[
                    ("number", "Payment", "integer"), ("opening", "Owed before", "money"),
                    ("interest", "Interest", "money"), ("principal", "Paid back", "money"),
                    ("closing", "Owed after", "money"),
                ]),
            ]
        },
        defaults: || json!(Borrowed::default()),
        run: |v, n| borrowed(parse(v)?, n),
    },
];

// ---- the loan --------------------------------------------------------------

struct Terms {
    amount: f64,
    rate: f64,
    years: usize,
    per_year: usize,
    interest_only: usize,
    extra: f64,
}

#[derive(Serialize, Clone, Copy)]
struct Payment {
    number: usize,
    opening: f64,
    interest: f64,
    principal: f64,
    closing: f64,
}

/// The payment that clears `amount` in `n` times at `i` a time.
fn level(amount: f64, i: f64, n: usize) -> f64 {
    let n = n as f64;
    if i == 0.0 {
        amount / n
    } else {
        amount * i / -(-n * i.ln_1p()).exp_m1()
    }
}

impl Terms {
    /// The usual payment once the loan is being paid back, and all of them.
    fn schedule(&self) -> (f64, Vec<Payment>) {
        let i = self.rate / self.per_year as f64;
        let all = self.years * self.per_year;
        let only = (self.interest_only * self.per_year).min(all);
        // With interest only to the end, the loan is due whole at the last one.
        let usual = if only < all { level(self.amount, i, all - only) } else { self.amount * i };
        let mut rows = Vec::with_capacity(all);
        let mut left = self.amount;
        for number in 1..=all {
            let interest = left * i;
            let due = if number <= only { 0.0 } else { usual - interest };
            // The last payment takes what rounding, or the interest-only years, left.
            let principal = if number == all { left } else { (due + self.extra).min(left) };
            rows.push(Payment { number, opening: left, interest, principal, closing: left - principal });
            left -= principal;
            if left <= self.amount * 1e-12 {
                break;
            }
        }
        (usual, rows)
    }
}

/// Interest, repayment and what is owed at the end of a year, from 0.
fn in_year(rows: &[Payment], year: usize, per_year: usize) -> (f64, f64, f64) {
    let part = &rows[(year * per_year).min(rows.len())..((year + 1) * per_year).min(rows.len())];
    (
        part.iter().map(|p| p.interest).sum(),
        part.iter().map(|p| p.principal).sum(),
        part.last().map_or(0.0, |p| p.closing),
    )
}

#[derive(Serialize, Deserialize)]
struct Borrowed {
    amount: f64,
    rate: f64,
    years: usize,
    payments_per_year: usize,
    interest_only: usize,
    due_after: usize,
    extra: f64,
    fees: f64,
}

impl Default for Borrowed {
    fn default() -> Self {
        Self {
            amount: 200_000.0,
            rate: 0.06,
            years: 30,
            payments_per_year: 12,
            interest_only: 0,
            due_after: 0,
            extra: 0.0,
            fees: 2_000.0,
        }
    }
}

fn borrowed(i: Borrowed, notes: &mut Notes) -> Answer {
    let terms = Terms {
        amount: i.amount,
        rate: i.rate,
        years: i.years,
        per_year: i.payments_per_year,
        interest_only: i.interest_only,
        extra: i.extra,
    };
    let (usual, mut rows) = terms.schedule();
    let mut rest = 0.0;
    if i.due_after > 0 && rows.len() > i.due_after * i.payments_per_year {
        rows.truncate(i.due_after * i.payments_per_year);
        if let Some(last) = rows.last_mut() {
            rest = last.closing;
            last.principal += rest;
            last.closing = 0.0;
        }
    }
    let interest: f64 = rows.iter().map(|p| p.interest).sum();
    let years: Vec<Value> = (0..rows.len().div_ceil(i.payments_per_year))
        .map(|y| {
            let (interest, principal, closing) = in_year(&rows, y, i.payments_per_year);
            json!({"year": y + 1, "interest": interest, "principal": principal, "paid": interest + principal, "closing": closing})
        })
        .collect();
    // The rate a time at which what is paid is worth what was received.
    let got = i.amount - i.fees;
    let owed = |r: f64| rows.iter().rev().fold(0.0, |s, p| (s + p.interest + p.principal) / (1.0 + r)) - got;
    let cost = if i.amount > 0.0 && got > 0.0 {
        math::root(owed, -0.5, 1.0)
            .ok_or_else(|| "The fees are so large that the yearly cost cannot be worked out.".to_string())
    } else {
        Err("Nothing is received once the fees are taken off, so there is no yearly cost.".to_string())
    };
    let cost = notes.take(cost);
    let n = i.payments_per_year as f64;
    Ok(json!({
        "payment": usual,
        "payments": rows,
        "number_of_payments": rows.len(),
        "due_at_the_end": rest,
        "total_interest": interest,
        "total_paid": interest + i.amount + i.fees,
        "years": years,
        "rate_with_compounding": (1.0 + i.rate / n).powf(n) - 1.0,
        "rate_with_fees": cost.map(|c| c * n),
        "rate_with_fees_and_compounding": cost.map(|c| (1.0 + c).powf(n) - 1.0),
    }))
}

// ---- the building ----------------------------------------------------------

#[derive(Serialize, Deserialize)]
struct Property {
    price: f64,
    buying_costs: f64,
    rent: f64,
    other_income: f64,
    vacancy: f64,
    expenses: f64,
    reserves: f64,
    rent_growth: f64,
    expense_growth: f64,
    loan_to_value: f64,
    interest: f64,
    loan_years: usize,
    interest_only: usize,
    years: usize,
    exit_cap_rate: f64,
    selling_costs: f64,
    discount_rate: f64,
}

impl Default for Property {
    fn default() -> Self {
        Self {
            price: 1_000_000.0,
            buying_costs: 0.02,
            rent: 110_000.0,
            other_income: 5_000.0,
            vacancy: 0.05,
            expenses: 38_000.0,
            reserves: 4_000.0,
            rent_growth: 0.03,
            expense_growth: 0.025,
            loan_to_value: 0.65,
            interest: 0.055,
            loan_years: 30,
            interest_only: 0,
            years: 7,
            exit_cap_rate: 0.07,
            selling_costs: 0.03,
            discount_rate: 0.09,
        }
    }
}

fn property(i: Property, notes: &mut Notes) -> Answer {
    let loan = i.price * i.loan_to_value;
    let put_in = i.price * (1.0 + i.buying_costs) - loan;
    let (_, payments) = Terms {
        amount: loan,
        rate: i.interest,
        years: i.loan_years,
        per_year: 12,
        interest_only: i.interest_only,
        extra: 0.0,
    }
    .schedule();
    // Rent, empty part, costs and what is left, in a year from 0.
    let run = |t: usize| {
        let (up, dearer) = ((1.0 + i.rent_growth).powi(t as i32), (1.0 + i.expense_growth).powi(t as i32));
        let full = (i.rent + i.other_income) * up;
        let (empty, costs) = (full * i.vacancy, i.expenses * dearer);
        (full, empty, costs, full - empty - costs, i.reserves * dearer)
    };
    let (mut with_loan, mut without) = (vec![(0.0, -put_in)], vec![(0.0, -i.price * (1.0 + i.buying_costs))]);
    let mut years = Vec::with_capacity(i.years);
    let mut owed = loan;
    for t in 0..i.years {
        let (full, empty, costs, income, reserves) = run(t);
        let (interest, principal, closing) = in_year(&payments, t, 12);
        let service = interest + principal;
        owed = closing;
        let cash = income - reserves - service;
        with_loan.push((t as f64 + 1.0, cash));
        without.push((t as f64 + 1.0, income - reserves));
        let mut row = json!({
            "year": t + 1, "rent_and_other_income": full, "stands_empty": empty, "running_costs": costs,
            "net_operating_income": income, "reserves": reserves,
            "interest": interest, "principal": principal, "cash_flow": cash, "loan_left": closing,
        });
        // Left out, not empty, once there is no loan or no money of one's own.
        if service > 0.0 {
            row["debt_service_coverage"] = json!(income / service);
        }
        if put_in > 0.0 {
            row["cash_on_cash"] = json!(cash / put_in);
        }
        years.push(row);
    }
    // The buyer pays for the income of the year to come.
    let next = run(i.years).3;
    let sold = (next / i.exit_cap_rate).max(0.0);
    notes.remark(
        next <= 0.0,
        "The building earns nothing in the year after the sale, so it is taken to sell for nothing.",
    );
    let costs = sold * i.selling_costs;
    let last = with_loan.len() - 1;
    with_loan[last].1 += sold - costs - owed;
    without[last].1 += sold - costs;

    let (full, empty, running, income, reserves) = run(0);
    let (interest, principal, _) = in_year(&payments, 0, 12);
    let service = interest + principal;
    notes.when(
        put_in <= 0.0,
        "The loan pays for all of it: with no money of your own at stake there is no return on it.",
    );
    let own = if put_in > 0.0 { irr(&with_loan) } else { Ok(f64::NAN) };
    let mut first = json!({
        "net_operating_income": income, "cap_rate": income / i.price, "cash_flow": income - reserves - service,
        "expense_ratio": running / (full - empty),
        "break_even_occupancy": (running + reserves + service) / full, "price_to_rent": i.price / i.rent,
    });
    notes.when(
        full == 0.0 || i.rent == 0.0 || full == empty,
        "Without rent there is nothing to set the price and the costs against.",
    );
    if service > 0.0 {
        first["debt_service_coverage"] = json!(income / service);
        first["income_to_loan"] = json!(income / loan);
    }
    if put_in > 0.0 {
        first["cash_on_cash"] = json!((income - reserves - service) / put_in);
    }
    let back: f64 = with_loan[1..].iter().map(|f| f.1).sum();
    Ok(json!({
        "money_put_in": put_in,
        "loan": loan,
        "first_year": first,
        "years": years,
        "sale": {"income_of_the_next_year": next, "price": sold, "costs": costs, "loan_paid_off": owed, "left": sold - costs - owed},
        "irr": notes.take(own),
        "irr_without_loan": notes.take(irr(&without)),
        "net_present_value": npv(i.discount_rate, &with_loan),
        "multiple_of_money": if put_in > 0.0 { back / put_in } else { f64::NAN },
        "cash_flows": with_loan.iter().map(|(t, c)| json!({"year": t, "amount": c})).collect::<Vec<_>>(),
    }))
}

#[cfg(test)]
mod tests {
    use super::super::run;
    use super::super::tests::{close, get, near};
    use super::*;

    #[test]
    fn a_loan_by_hand() {
        // The usual textbook mortgage: 200,000 at 6% over 30 years is 1,199.10
        // a month.
        let v = run("loan", json!({"fees": 0})).unwrap();
        close(&v, "payment", 1199.10, 0.005);
        // Without fees the true cost is the rate itself.
        close(&v, "rate_with_fees", 0.06, 1e-10);
        close(&v, "rate_with_fees_and_compounding", 1.005_f64.powi(12) - 1.0, 1e-10);
        // Two yearly payments on 100 at 10%: 100·0.1/(1 − 1/1.21) = 57.619.
        let v =
            run("loan", json!({"amount": 100, "rate": 0.1, "years": 2, "payments_per_year": 1, "fees": 0})).unwrap();
        close(&v, "payment", 12.1 / 0.21, 1e-12);
        close(&v["payments"][0], "principal", 12.1 / 0.21 - 10.0, 1e-12);
    }

    #[test]
    fn loans_end_where_they_should() {
        let odd = [
            json!({}),
            json!({"rate": 0}),
            json!({"interest_only": 5}),
            json!({"interest_only": 30}),
            json!({"extra": 300}),
            json!({"due_after": 7}),
            json!({"payments_per_year": 1, "years": 1}),
            json!({"rate": 2.0, "years": 50}),
        ];
        for input in odd {
            let v = run("loan", input).unwrap();
            let p = v["payments"].as_array().unwrap();
            near(get(p.last().unwrap(), "closing"), 0.0, 1e-6);
            near(p.iter().map(|x| get(x, "principal")).sum(), 200_000.0, 1e-5);
            near(
                v["years"].as_array().unwrap().iter().map(|x| get(x, "interest")).sum(),
                get(&v, "total_interest"),
                1e-5,
            );
            p.windows(2).for_each(|w| near(get(&w[0], "closing"), get(&w[1], "opening"), 0.0));
        }
        let v = run("loan", json!({"amount": 0})).unwrap();
        assert!(v["rate_with_fees"].is_null() && v["note"].is_string());
    }

    #[test]
    fn a_building_by_hand() {
        // 115,000·0.95 − 38,000 = 71,250 on a price of a million: 7.125%.
        let v = run("property", json!({})).unwrap();
        close(&v["first_year"], "net_operating_income", 71_250.0, 1e-9);
        close(&v["first_year"], "cap_rate", 0.07125, 1e-12);
        close(&v, "money_put_in", 370_000.0, 1e-9);
        let paid = 12.0 * level(650_000.0, 0.055 / 12.0, 360);
        close(&v["first_year"], "debt_service_coverage", 71_250.0 / paid, 1e-9);
        close(&v["first_year"], "cash_on_cash", (67_250.0 - paid) / 370_000.0, 1e-9);
        // The return found makes the cash flows worth nothing.
        let f: Vec<(f64, f64)> =
            v["cash_flows"].as_array().unwrap().iter().map(|r| (get(r, "year"), get(r, "amount"))).collect();
        near(npv(get(&v, "irr"), &f), 0.0, 1e-5);
    }

    #[test]
    fn a_building_that_never_changes_earns_its_yield() {
        // No growth, costs or loan, sold at the yield it was bought at.
        let input = json!({
            "buying_costs": 0, "selling_costs": 0, "reserves": 0, "rent_growth": 0, "expense_growth": 0,
            "loan_to_value": 0, "exit_cap_rate": 0.07125,
        });
        let v = run("property", input).unwrap();
        close(&v, "irr", 0.07125, 1e-10);
        close(&v, "irr_without_loan", 0.07125, 1e-10);
        assert!(v["first_year"].get("debt_service_coverage").is_none() && v.get("note").is_none());
        // Borrowing below what the building earns lifts the return.
        let v = run("property", json!({"interest": 0.03})).unwrap();
        assert!(get(&v, "irr") > get(&v, "irr_without_loan"));
        let v = run("property", json!({"loan_to_value": 1, "buying_costs": 0})).unwrap();
        assert!(v["irr"].is_null() && v["note"].as_str().unwrap().contains("no money of your own"));
    }
}
