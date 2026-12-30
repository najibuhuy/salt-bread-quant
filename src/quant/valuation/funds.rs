//! What a private or a hedge fund earns, for its investors and its managers.

use super::tool::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const FLOWS: &[Field] = &[number("year", "Year", 0.0, 50.0), money("amount", "Amount (paid is below 0)")];

const CALLS: &[Field] = &[
    number("year", "Year", 0.0, 50.0),
    amount("paid_in", "Paid in"),
    amount("paid_out", "Paid out"),
    price("index", "Market index").optional(),
];

const PAYOUTS: &[Field] = &[CALLS[0], CALLS[1], CALLS[2]];

pub const TOOLS: &[Tool] = &[
    Tool {
        name: "cash_flows",
        label: "Present value and internal rate of return",
        group: "Property and funds",
        about: "Finds what dated payments are worth today, the yearly return they give, and when the money is back.",
        source: "Brealey, Myers and Allen, Principles of Corporate Finance",
        fields: &[
            table("flows", "Payments", 1, 200, FLOWS),
            rate("discount_rate", "Discount rate", -0.9, 5.0),
            rate("reinvest_rate", "Rate earned on what comes in", -0.5, 5.0),
        ],
        outputs: || {
            vec![
                out::told("net_present_value", "Worth today", "money", "All payments discounted to today: above 0 they earn more than the discount rate."),
                out::told("irr", "Return a year", "rate", "The internal rate of return: the rate at which the payments are worth nothing today."),
                out::told("modified_irr", "Return a year, reinvested", "rate", "The same, when what comes in earns the rate given above instead of the return itself."),
                out::one("present_value_for_each_one_paid", "Worth of each one paid in", "number"),
                out::one("years_until_back", "Years until the money is back", "number"),
                out::one("years_until_back_discounted", "The same, discounted", "number"),
                out::lines("by_rate", "Worth today by discount rate", ("rate", "rate"), &[("net_present_value", "Worth today", "money")]),
                out::table("flows", "The payments", &[
                    ("year", "Year", "number"), ("amount", "Amount", "money"),
                    ("discount_factor", "Discount factor", "number"), ("present_value", "Worth today", "money"),
                    ("sum", "Sum so far", "money"),
                    ("sum_of_present_values", "Sum of worth today", "money"),
                ]),
            ]
        },
        defaults: || json!(Dated::default()),
        run: |v, n| dated(parse(v)?, n),
    },
    Tool {
        name: "fund",
        label: "Private fund performance",
        group: "Property and funds",
        about: "Measures a private fund by its return and multiples, and against the same money put in the market index on the same days.",
        source: "Kaplan and Schoar (2005) for the public market equivalent; Long and Nickels (1996) for the index comparison",
        fields: &[
            table("flows", "Payments and the index", 1, 200, CALLS),
            amount("value_left", "Value still held at the end"),
            amount("committed", "Money promised to the fund").optional(),
        ],
        outputs: || {
            let m = |k: &str| format!("public_market_equivalent.{k}");
            vec![
                out::told("irr", "Return a year", "rate", "The internal rate of return, with the value still held counted as paid out at the end."),
                out::told("tvpi", "Total value for each one paid in", "number", "Paid out and still held, over paid in (TVPI)."),
                out::told("dpi", "Of which paid out", "number", "Money really received, over paid in (DPI)."),
                out::told("rvpi", "Of which still held", "number", "Value on paper, over paid in (RVPI)."),
                out::told(&m("kaplan_schoar"), "Against the market", "number", "Kaplan and Schoar's public market equivalent: above 1 the fund did better than the index."),
                out::told(&m("long_nickels_irr"), "Return a year of the same money in the index", "rate", "Long and Nickels' comparison."),
                out::one(&m("irr_above_index"), "The fund above it", "rate"),
                out::one("profit", "Profit", "money"),
                out::one("paid_in", "Paid in", "money"),
                out::one("paid_out", "Paid out", "money"),
                out::one("paid_in_of_promised", "Paid in, of what was promised", "rate"),
                out::one("multiple_of_money", "Money back for each one put in", "number"),
                out::lines("flows", "Money in and out, added up", ("year", "number"), &[("sum", "Sum so far", "money")]),
                out::table("flows", "The payments", &[("year", "Year", "number"), ("paid_in", "Paid in", "money"), ("paid_out", "Paid out", "money"), ("net", "Net", "money"), ("sum", "Sum so far", "money")]),
                out::one(&m("paid_in_grown_with_index"), "Paid in, had it grown with the index", "money"),
                out::one(&m("paid_out_grown_with_index"), "Paid out, had it grown with the index", "money"),
                out::one(&m("long_nickels_value_left_in_index"), "Left at the end in the index", "money"),
            ]
        },
        defaults: || json!(Fund::default()),
        run: |v, n| fund(parse(v)?, n),
    },
    Tool {
        name: "waterfall",
        label: "Distribution waterfall",
        group: "Property and funds",
        about: "Shares each payout of a fund between investors and managers: money back, a first return, the managers' catch-up, then the split.",
        source: "Whole-fund (European) waterfall, as in Metrick and Yasuda, Venture Capital and the Finance of Innovation",
        fields: &[
            table("flows", "Payments", 1, 200, PAYOUTS),
            rate("hurdle", "First return to the investors, a year", 0.0, 1.0).about("The hurdle: the managers share in profit only after it. 8% is usual."),
            rate("catch_up", "Managers' part while they catch up (0: none)", 0.0, 1.0).about("After the first return, payouts go to the managers at this rate until they hold their part of all profit."),
            rate("carry", "Managers' part of the profit", 0.0, 0.9).about("Known as carried interest. 20% is usual."),
        ],
        outputs: || {
            vec![
                out::one("to_investors", "To the investors", "money"),
                out::one("to_managers", "To the managers", "money"),
                out::one("managers_part_of_profit", "Managers' part of the profit", "rate"),
                out::one("investors_irr", "Investors' return a year", "rate"),
                out::one("profit", "Profit of the fund", "money"),
                out::told("managers_would_give_back", "Managers would give back", "money", "What they hold above their part of the profit in the end, known as the clawback."),
                out::table("tiers", "Step by step", &[("tier", "Step", "text"), ("to_investors", "Investors", "money"), ("to_managers", "Managers", "money")]),
                out::table("flows", "Each payment", &[
                    ("year", "Year", "number"), ("paid_in", "Paid in", "money"), ("paid_out", "Paid out", "money"),
                    ("money_back", "Money back", "money"), ("first_return", "First return", "money"),
                    ("catch_up_to_managers", "Catch-up, managers", "money"),
                    ("catch_up_to_investors", "Catch-up, investors", "money"),
                    ("split_to_managers", "Split, managers", "money"),
                    ("split_to_investors", "Split, investors", "money"), ("to_investors", "Investors in all", "money"),
                    ("to_managers", "Managers in all", "money"),
                    ("money_still_out", "Money still out", "money"),
                    ("first_return_still_due", "First return still due", "money"),
                ]),
            ]
        },
        defaults: || json!(Waterfall::default()),
        run: |v, n| waterfall(parse(v)?, n),
    },
    Tool {
        name: "hedge_fund_fees",
        label: "Hedge fund fees",
        group: "Property and funds",
        about: "Takes yearly fees and a part of new profit off a fund's returns, where profit counts only above the highest value reached before.",
        source: "Goetzmann, Ingersoll and Ross (2003), High-water marks and hedge fund management contracts",
        fields: &[
            amount("start", "Money at the start"),
            rates("returns", "Returns before fees, one for each period", -1.0, 10.0).entries(1, 600),
            whole("per_year", "Periods a year", 1.0, 12.0),
            rate("yearly_fee", "Yearly fee, of the value at the start of the period", 0.0, 0.2),
            rate("profit_fee", "Part of new profit", 0.0, 0.9),
            rate("hurdle", "Return due before it, a year", 0.0, 0.5),
            choice("hurdle_kind", "Once that is passed, the fee is on", &[("hard", "Only the profit above it"), ("soft", "All new profit")]),
            choice("paid", "Fee on profit is paid", &[("yearly", "Each year"), ("each_period", "Each period")]),
        ],
        outputs: || {
            vec![
                out::one("return_a_year", "Return a year after fees", "rate"),
                out::one("return_a_year_without_fees", "Return a year before fees", "rate"),
                out::one("all_fees", "All fees", "money"),
                out::one("yearly_fees", "Yearly fees", "money"),
                out::one("profit_fees", "Fees on profit", "money"),
                out::one("value", "Value in the end", "money"),
                out::one("value_without_fees", "Value without any fees", "money"),
                out::told("highest_value", "Highest value reached", "money", "The high-water mark: new profit counts only above it."),
                out::one("needed_to_earn_profit_fees_again", "Gain needed before the next fee on profit", "rate"),
                out::lines("periods", "Value after fees", ("period", "integer"), &[("value", "Value", "money"), ("highest_value_before", "Highest value before", "money")]),
                out::table("periods", "Period by period", &[
                    ("period", "Period", "integer"), ("opening", "Value at the start", "money"),
                    ("return", "Return", "rate"), ("yearly_fee", "Yearly fee", "money"),
                    ("value_before_profit_fee", "Before the fee on profit", "money"),
                    ("highest_value_before", "Highest value before", "money"), ("new_profit", "New profit", "money"),
                    ("profit_fee", "Fee on it", "money"), ("profit_fee_paid", "Paid now", "boolean"),
                    ("value", "Value", "money"),
                ]),
            ]
        },
        defaults: || json!(Hedge::default()),
        run: |v, n| hedge(parse(v)?, n),
    },
];

// ---- dated payments --------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Copy)]
struct Flow {
    year: f64,
    amount: f64,
}

#[derive(Serialize, Deserialize)]
struct Dated {
    flows: Vec<Flow>,
    discount_rate: f64,
    reinvest_rate: f64,
}

impl Default for Dated {
    fn default() -> Self {
        let amounts = [-1_000.0, 200.0, 300.0, 400.0, 500.0];
        Self {
            flows: amounts.iter().enumerate().map(|(t, a)| Flow { year: t as f64, amount: *a }).collect(),
            discount_rate: 0.08,
            reinvest_rate: 0.05,
        }
    }
}

fn dated(mut i: Dated, notes: &mut Notes) -> Answer {
    i.flows.sort_by(|a, b| a.year.total_cmp(&b.year));
    let flows: Vec<(f64, f64)> = i.flows.iter().map(|f| (f.year, f.amount)).collect();
    let end = flows[flows.len() - 1].0;
    let all = irrs(&flows);
    let one = notes.take(irr(&flows));

    // When the sum so far first stops being below 0, between two payments in proportion.
    let back = |f: &dyn Fn(&(f64, f64)) -> f64| {
        let (mut sum, mut last, mut owed) = (0.0, 0.0, false);
        for p in &flows {
            let next = sum + f(p);
            if owed && next >= 0.0 {
                return Some(last + (p.0 - last) * -sum / (next - sum));
            }
            owed |= next < 0.0;
            (sum, last) = (next, p.0);
        }
        None
    };
    let worth = |p: &(f64, f64)| p.1 * (1.0 + i.discount_rate).powf(-p.0);
    let (plain, discounted) = (back(&|p| p.1), back(&worth));
    notes.when(
        plain.is_none() || discounted.is_none(),
        "Where the money does not come back within these payments there is no time for it.",
    );

    let paid: f64 = -flows.iter().filter(|p| p.1 < 0.0).map(worth).sum::<f64>();
    let grown: f64 = flows.iter().filter(|p| p.1 > 0.0).map(|p| p.1 * (1.0 + i.reinvest_rate).powf(end - p.0)).sum();
    let modified = if paid > 0.0 && grown > 0.0 && end > 0.0 { (grown / paid).powf(1.0 / end) - 1.0 } else { f64::NAN };
    notes
        .when(modified.is_nan() || paid == 0.0, "Without money both paid and received there is no return to work out.");
    let (mut sum, mut value) = (0.0, 0.0);
    let rows: Vec<Value> = flows
        .iter()
        .map(|p| {
            let now = worth(p);
            (sum, value) = (sum + p.1, value + now);
            json!({"year": p.0, "amount": p.1, "discount_factor": (1.0 + i.discount_rate).powf(-p.0), "present_value": now, "sum": sum, "sum_of_present_values": value})
        })
        .collect();
    Ok(json!({
        "net_present_value": value,
        "irr": one,
        "all_rates": all,
        "modified_irr": modified,
        "present_value_for_each_one_paid": (value + paid) / paid,
        "years_until_back": plain,
        "years_until_back_discounted": discounted,
        "flows": rows,
        "by_rate": (-2..=10).map(|k| f64::from(k) * 0.05).map(|r| json!({"rate": r, "net_present_value": npv(r, &flows)})).collect::<Vec<_>>(),
    }))
}

// ---- private funds ---------------------------------------------------------

#[derive(Serialize, Deserialize, Clone)]
struct Call {
    year: f64,
    paid_in: f64,
    paid_out: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    index: Option<f64>,
}

#[derive(Serialize, Deserialize)]
struct Fund {
    flows: Vec<Call>,
    value_left: f64,
    committed: Option<f64>,
}

fn calls(rows: &[[f64; 4]]) -> Vec<Call> {
    rows.iter().map(|r| Call { year: r[0], paid_in: r[1], paid_out: r[2], index: Some(r[3]) }).collect()
}

impl Default for Fund {
    fn default() -> Self {
        Self {
            flows: calls(&[
                [0.0, 30.0, 0.0, 100.0],
                [1.0, 25.0, 0.0, 109.0],
                [2.0, 20.0, 5.0, 104.0],
                [3.0, 10.0, 15.0, 121.0],
                [4.0, 5.0, 25.0, 133.0],
                [5.0, 0.0, 35.0, 140.0],
                [6.0, 0.0, 20.0, 158.0],
            ]),
            value_left: 40.0,
            committed: Some(100.0),
        }
    }
}

fn fund(mut i: Fund, notes: &mut Notes) -> Answer {
    i.flows.sort_by(|a, b| a.year.total_cmp(&b.year));
    let (paid, got): (f64, f64) = i.flows.iter().fold((0.0, 0.0), |s, f| (s.0 + f.paid_in, s.1 + f.paid_out));
    notes.when(paid == 0.0, "Nothing was paid in, so there is nothing to measure the return against.");
    let end = i.flows[i.flows.len() - 1].year;
    let net: Vec<(f64, f64)> = i.flows.iter().map(|f| (f.year, f.paid_out - f.paid_in)).collect();
    let with = |last: f64| net.iter().copied().chain([(end, last)]).collect::<Vec<_>>();
    let own = irr(&with(i.value_left));
    let mut sum = 0.0;
    let rows: Vec<Value> = net
        .iter()
        .zip(&i.flows)
        .map(|((t, n), f)| {
            sum += n;
            json!({"year": t, "paid_in": f.paid_in, "paid_out": f.paid_out, "net": n, "sum": sum})
        })
        .collect();
    let mut out = json!({
        "irr": notes.take(own.clone()),
        "multiple_of_money": (got + i.value_left) / paid,
        "dpi": got / paid,
        "rvpi": i.value_left / paid,
        "tvpi": (got + i.value_left) / paid,
        "paid_in": paid,
        "paid_out": got,
        "profit": got + i.value_left - paid,
        "flows": rows,
    });
    if let Some(c) = i.committed.filter(|c| *c > 0.0) {
        out["paid_in_of_promised"] = json!(paid / c);
    }

    let index: Vec<f64> = i.flows.iter().filter_map(|f| f.index).collect();
    if index.len() < i.flows.len() {
        notes.remark(true, "The comparison with the market is left out: it needs the index on every date.");
        return Ok(out);
    }
    // Each payment carried to the end as the index moved from its day.
    let growth: Vec<f64> = index.iter().map(|x| index[index.len() - 1] / x).collect();
    let grown = |f: fn(&Call) -> f64| i.flows.iter().zip(&growth).map(|(c, g)| f(c) * g).sum::<f64>();
    let (ins, outs) = (grown(|c| c.paid_in), grown(|c| c.paid_out));
    // Long and Nickels: the same money in and out of the index leaves this.
    let left = ins - outs;
    let market = if left < 0.0 {
        Err("In the index the money would have run out before the fund's last payouts, so the comparison of Long and Nickels has no answer.".to_string())
    } else {
        irr(&with(left)).map_err(|_| "The index comparison has no single rate of return.".to_string())
    };
    let market = notes.take(market);
    out["public_market_equivalent"] = json!({
        "kaplan_schoar": (outs + i.value_left) / ins,
        "paid_in_grown_with_index": ins,
        "paid_out_grown_with_index": outs,
        "long_nickels_value_left_in_index": left,
        "long_nickels_irr": market,
        "irr_above_index": own.ok().zip(market).map(|(a, b)| a - b),
        "index_growth": growth,
    });
    Ok(out)
}

#[derive(Serialize, Deserialize)]
struct Waterfall {
    flows: Vec<Call>,
    hurdle: f64,
    catch_up: f64,
    carry: f64,
}

impl Default for Waterfall {
    fn default() -> Self {
        let mut flows =
            calls(&[[0.0, 100.0, 0.0, 1.0], [3.0, 0.0, 60.0, 1.0], [5.0, 0.0, 120.0, 1.0], [6.0, 0.0, 40.0, 1.0]]);
        flows.iter_mut().for_each(|f| f.index = None);
        Self { flows, hurdle: 0.08, catch_up: 1.0, carry: 0.2 }
    }
}

fn waterfall(mut i: Waterfall, notes: &mut Notes) -> Answer {
    if i.catch_up > 0.0 && i.catch_up <= i.carry {
        return Err(
            "The managers' part while they catch up must be above their part of the profit, or 0 for no catch-up."
                .into(),
        );
    }
    i.flows.sort_by(|a, b| a.year.total_cmp(&b.year));
    let (mut capital, mut due, mut when) = (0.0, 0.0, i.flows[0].year);
    // Profit already paid to investors and to managers.
    let (mut theirs, mut ours) = (0.0, 0.0);
    let (mut paid, mut out) = (0.0, 0.0);
    let mut sums = [0.0; 6];
    let (mut rows, mut investors) = (Vec::with_capacity(i.flows.len()), Vec::with_capacity(i.flows.len()));
    for f in &i.flows {
        due += (capital + due) * ((1.0 + i.hurdle).powf(f.year - when) - 1.0);
        when = f.year;
        capital += f.paid_in;
        let mut left = f.paid_out;
        let mut take = |most: f64| {
            let x = left.min(most.max(0.0));
            left -= x;
            x
        };
        let back = take(capital);
        let first = take(due);
        capital -= back;
        due -= first;
        theirs += first;
        // x shared out as catch_up : 1 − catch_up, until the managers hold their
        // part of all profit: ours + c·x = carry·(theirs + ours + x). The first
        // return can come due again after money is called late, and then so
        // does the catch-up.
        let short = (i.carry * (theirs + ours) - ours).max(0.0);
        let caught = if i.catch_up > 0.0 { take(short / (i.catch_up - i.carry)) } else { 0.0 };
        let rest = take(f64::MAX);
        let part =
            [back, first, caught * i.catch_up, caught * (1.0 - i.catch_up), rest * i.carry, rest * (1.0 - i.carry)];
        ours += part[2] + part[4];
        theirs += part[3] + part[5];
        paid += f.paid_in;
        out += f.paid_out;
        sums.iter_mut().zip(part).for_each(|(s, p)| *s += p);
        let to_investors = back + first + part[3] + part[5];
        investors.push((f.year, to_investors - f.paid_in));
        rows.push(json!({
            "year": f.year, "paid_in": f.paid_in, "paid_out": f.paid_out, "money_back": back, "first_return": first,
            "catch_up_to_managers": part[2],
            "catch_up_to_investors": part[3], "split_to_managers": part[4], "split_to_investors": part[5],
            "to_investors": to_investors,
            "to_managers": part[2] + part[4], "money_still_out": capital, "first_return_still_due": due,
        }));
    }
    let profit = out - paid;
    // Money called after the managers were paid can leave them with too much.
    let owed_back = (ours - i.carry * profit.max(0.0)).max(0.0);
    let owed_back = if owed_back > 1e-9 * out { owed_back } else { 0.0 };
    notes.remark(owed_back > 0.0, "The managers hold more than their part of the profit in the end, because money was called or lost after they were paid: that is what they would give back.");
    notes.when(profit <= 0.0, "The fund made no profit, so the managers have no part of one.");
    Ok(json!({
        "to_investors": out - ours,
        "to_managers": ours,
        "profit": profit,
        "managers_part_of_profit": if profit > 0.0 { ours / profit } else { f64::NAN },
        "managers_would_give_back": owed_back,
        "investors_irr": notes.take(irr(&investors)),
        "tiers": [
            {"tier": "Money back", "to_investors": sums[0], "to_managers": 0.0},
            {"tier": "First return", "to_investors": sums[1], "to_managers": 0.0},
            {"tier": "Catch-up", "to_investors": sums[3], "to_managers": sums[2]},
            {"tier": "Split", "to_investors": sums[5], "to_managers": sums[4]},
        ],
        "flows": rows,
    }))
}

// ---- hedge funds -----------------------------------------------------------

#[derive(Serialize, Deserialize)]
struct Hedge {
    start: f64,
    returns: Vec<f64>,
    per_year: usize,
    yearly_fee: f64,
    profit_fee: f64,
    hurdle: f64,
    hurdle_kind: String,
    paid: String,
}

impl Default for Hedge {
    fn default() -> Self {
        Self {
            start: 100.0,
            returns: vec![0.2, -0.1, 0.1, 0.15],
            per_year: 1,
            yearly_fee: 0.02,
            profit_fee: 0.2,
            hurdle: 0.0,
            hurdle_kind: "hard".into(),
            paid: "yearly".into(),
        }
    }
}

fn hedge(i: Hedge, notes: &mut Notes) -> Answer {
    let (mut value, mut mark, mut since) = (i.start, i.start, 0usize);
    let (mut gross, mut yearly, mut profit, mut net) = (i.start, 0.0, 0.0, i.start);
    let mut rows = Vec::with_capacity(i.returns.len());
    let n = i.per_year as f64;
    for (t, r) in i.returns.iter().enumerate() {
        let open = value;
        since += 1;
        gross *= 1.0 + r;
        let grown = open * (1.0 + r);
        let fee = (open * i.yearly_fee / n).min(grown);
        let before = grown - fee;
        // The profit fee starts above the highest value so far, or above that
        // with the hurdle on it for the time since the last one was paid.
        let bar = mark * (1.0 + i.hurdle).powf(since as f64 / n);
        let new = if before <= bar {
            0.0
        } else if i.hurdle_kind == "soft" {
            before - mark
        } else {
            before - bar
        };
        let due = new * i.profit_fee;
        net = before - due;
        let settled = i.paid == "each_period" || (t + 1) % i.per_year == 0 || t + 1 == i.returns.len();
        rows.push(json!({
            "period": t + 1, "opening": open, "return": r, "yearly_fee": fee, "value_before_profit_fee": before,
            "highest_value_before": mark,
            "new_profit": new, "profit_fee": due, "profit_fee_paid": settled, "value": net,
        }));
        yearly += fee;
        value = before;
        if settled {
            value = net;
            profit += due;
            mark = mark.max(net);
            since = 0;
        }
    }
    let years = i.returns.len() as f64 / n;
    let yearly_return = |end: f64| if i.start > 0.0 { (end / i.start).powf(1.0 / years) - 1.0 } else { f64::NAN };
    notes.when(i.start == 0.0, "Without money at the start there is no return.");
    Ok(json!({
        "value": net,
        "value_without_fees": gross,
        "yearly_fees": yearly,
        "profit_fees": profit,
        "all_fees": yearly + profit,
        "return_a_year": yearly_return(net),
        "return_a_year_without_fees": yearly_return(gross),
        "highest_value": mark,
        "needed_to_earn_profit_fees_again": if net > 0.0 { (mark / net - 1.0).max(0.0) } else { 0.0 },
        "periods": rows,
    }))
}

#[cfg(test)]
mod tests {
    use super::super::run;
    use super::super::tests::{close, get, near};
    use super::*;

    #[test]
    fn dated_payments_by_hand() {
        // −100, then 60 and 60, at 10%: −100 + 54.5455 + 49.5868 = 4.1322.
        let f = |x: &[f64]| x.iter().enumerate().map(|(t, a)| json!({"year": t, "amount": a})).collect::<Vec<_>>();
        let v =
            run("cash_flows", json!({"flows": f(&[-100.0, 60.0, 60.0]), "discount_rate": 0.1, "reinvest_rate": 0.1}))
                .unwrap();
        close(&v, "net_present_value", 60.0 / 1.1 + 60.0 / 1.21 - 100.0, 1e-12);
        // Back after 1 year and 40 of the next 60.
        close(&v, "years_until_back", 1.0 + 40.0 / 60.0, 1e-12);
        // 60·1.1 + 60 = 126 on 100 over two years.
        close(&v, "modified_irr", 1.26_f64.sqrt() - 1.0, 1e-12);
        // 60x + 60x² = 100: x = (−1 + √(1 + 20/3))/2.
        close(&v, "irr", 2.0 / ((1.0 + 20.0_f64 / 3.0).sqrt() - 1.0) - 1.0, 1e-12);
        let v = run("cash_flows", json!({"flows": f(&[-100.0, 230.0, -132.0])})).unwrap();
        assert!(v["irr"].is_null() && v["note"].as_str().unwrap().contains("10.00% and 20.00%"), "{v}");
        let v = run("cash_flows", json!({"flows": f(&[-100.0])})).unwrap();
        assert!(v["irr"].is_null() && v["years_until_back"].is_null() && v["note"].is_string());
    }

    #[test]
    fn a_fund_by_hand() {
        // 100 in, 60 out after a year and 90 held after two; the index doubles
        // in the first year and stands still: in 200, out 60.
        let input = json!({"value_left": 90, "committed": 200, "flows": [
            {"year": 0, "paid_in": 100, "index": 1}, {"year": 1, "paid_out": 60, "index": 2}, {"year": 2, "index": 2},
        ]});
        let v = run("fund", input).unwrap();
        for (k, x) in [("dpi", 0.6), ("rvpi", 0.9), ("tvpi", 1.5), ("paid_in_of_promised", 0.5)] {
            close(&v, k, x, 1e-12);
        }
        let m = &v["public_market_equivalent"];
        close(m, "kaplan_schoar", 150.0 / 200.0, 1e-12);
        close(m, "long_nickels_value_left_in_index", 140.0, 1e-12);
        near(npv(get(m, "long_nickels_irr"), &[(0.0, -100.0), (1.0, 60.0), (2.0, 140.0)]), 0.0, 1e-10);
    }

    #[test]
    fn a_fund_that_is_the_index_equals_it() {
        // Money put in and taken out of the index itself: the equivalent is 1,
        // and both rates are the same, whatever the days.
        let index = [100.0, 130.0, 90.0, 140.0, 175.0];
        let (ins, outs) = ([50.0, 20.0, 30.0, 0.0, 0.0], [0.0, 10.0, 0.0, 25.0, 0.0]);
        let left: f64 = (0..5).map(|t| (ins[t] - outs[t]) * 175.0 / index[t]).sum();
        let flows: Vec<Value> =
            (0..5).map(|t| json!({"year": t, "paid_in": ins[t], "paid_out": outs[t], "index": index[t]})).collect();
        let v = run("fund", json!({"flows": flows, "value_left": left})).unwrap();
        close(&v["public_market_equivalent"], "kaplan_schoar", 1.0, 1e-12);
        close(&v["public_market_equivalent"], "irr_above_index", 0.0, 1e-10);
        let v = run("fund", json!({"flows": [{"year": 0, "paid_in": 10}, {"year": 1, "paid_out": 12}]})).unwrap();
        assert!(v.get("public_market_equivalent").is_none() && v["note"].as_str().unwrap().contains("every date"));
    }

    #[test]
    fn a_waterfall_by_hand() {
        // 100 for a year at 8%, 150 comes back: 100, then 8, then 2 so that the
        // managers hold a fifth of 10, then 40 split 32 to 8.
        let once = |out: f64, more: Value| {
            let mut i = json!({"flows": [{"year": 0, "paid_in": 100}, {"year": 1, "paid_out": out}]});
            i.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            run("waterfall", i).unwrap()
        };
        let v = once(150.0, json!({}));
        for (k, investors, managers) in [(0, 100.0, 0.0), (1, 8.0, 0.0), (2, 0.0, 2.0), (3, 32.0, 8.0)] {
            close(&v["tiers"][k], "to_investors", investors, 1e-9);
            close(&v["tiers"][k], "to_managers", managers, 1e-9);
        }
        close(&v, "managers_part_of_profit", 0.2, 1e-12);
        // Catching up by half: x/2 = 0.2·(8 + x) is x = 5.3333.
        close(&once(150.0, json!({"catch_up": 0.5}))["tiers"][2], "to_managers", 8.0 / 3.0, 1e-9);
        // Without a catch-up the managers get a fifth of the 42 above.
        close(&once(150.0, json!({"catch_up": 0})), "to_managers", 8.4, 1e-9);
        // Below the first return they get nothing.
        close(&once(105.0, json!({})), "to_managers", 0.0, 0.0);
        assert!(run("waterfall", json!({"catch_up": 0.1})).is_err());
    }

    #[test]
    fn a_waterfall_pays_out_what_comes_in() {
        let late = json!([{"year": 0, "paid_in": 50}, {"year": 2, "paid_out": 90}, {"year": 3, "paid_in": 60}, {"year": 7.5, "paid_out": 30}]);
        for input in [json!({}), json!({"flows": late}), json!({"catch_up": 0.6, "carry": 0.3}), json!({"hurdle": 0})] {
            let v = run("waterfall", input).unwrap();
            for f in v["flows"].as_array().unwrap() {
                near(get(f, "to_investors") + get(f, "to_managers"), get(f, "paid_out"), 1e-9);
            }
            let tiers = |k: &str| v["tiers"].as_array().unwrap().iter().map(|t| get(t, k)).sum::<f64>();
            near(tiers("to_investors"), get(&v, "to_investors"), 1e-9);
            near(tiers("to_managers"), get(&v, "to_managers"), 1e-9);
        }
        // Called again after the managers were paid, and lost: 90 + 30 is 10 of
        // profit, of which they may keep 2.
        let v = run("waterfall", json!({"flows": late})).unwrap();
        close(&v, "managers_would_give_back", get(&v, "to_managers") - 2.0, 1e-9);
        assert!(v["note"].as_str().unwrap().contains("give back"));
    }

    #[test]
    fn hedge_fund_fees_by_hand() {
        // 120 − 2 = 118; a fifth of 18 is 3.6: 114.4, the new mark.
        // 102.96 − 2.288 = 100.672, below it: no fee on profit.
        // 110.7392 − 2.01344 = 108.72576, still below.
        // 125.034624 − 2.1745152 = 122.8601088: a fifth of 8.4601088.
        let v = run("hedge_fund_fees", json!({})).unwrap();
        for (t, value) in [114.4, 100.672, 108.72576, 122.8601088 - 0.2 * 8.4601088].into_iter().enumerate() {
            close(&v["periods"][t], "value", value, 1e-9);
        }
        close(&v, "profit_fees", 3.6 + 1.69202176, 1e-9);
        // 10% of 100, no yearly fee, 4% due first: a fifth of 6, or of all 10.
        let one = |kind: &str| json!({"returns": [0.1], "yearly_fee": 0, "hurdle": 0.04, "hurdle_kind": kind});
        close(&run("hedge_fund_fees", one("hard")).unwrap(), "value", 108.8, 1e-9);
        close(&run("hedge_fund_fees", one("soft")).unwrap(), "value", 108.0, 1e-9);
        // Two half-years, up and back down: paid each time the first gain costs
        // a fee; paid yearly it does not.
        let two = |paid: &str| json!({"returns": [0.1, -0.1], "per_year": 2, "yearly_fee": 0, "paid": paid});
        close(&run("hedge_fund_fees", two("each_period")).unwrap(), "profit_fees", 2.0, 1e-9);
        close(&run("hedge_fund_fees", two("yearly")).unwrap(), "profit_fees", 0.0, 0.0);
        close(&run("hedge_fund_fees", two("yearly")).unwrap(), "value", 99.0, 1e-9);
        // All of it lost.
        close(&run("hedge_fund_fees", json!({"returns": [-1, 0.5]})).unwrap(), "value", 0.0, 0.0);
    }
}
