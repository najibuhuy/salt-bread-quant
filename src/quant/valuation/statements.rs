//! What a company's accounts say: ratios, where its return on equity comes
//! from, and the scores that look for weakness, bankruptcy or made-up profit.

use super::tool::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

const PERIOD: &[Field] = &[
    text("label", "Year"),
    amount("revenue", "Revenue"),
    amount("cost_of_goods", "Cost of goods sold"),
    amount("selling_costs", "Selling and office costs"),
    amount("depreciation", "Depreciation"),
    money("ebit", "Operating profit (EBIT)"),
    amount("interest", "Interest paid"),
    money("tax", "Tax"),
    money("net_income", "Net income"),
    money("operating_cash_flow", "Cash from operations"),
    amount("capital_spending", "Capital spending"),
    amount("dividends", "Dividends"),
    count("shares", "Shares"),
    amount("price", "Share price"),
    amount("cash", "Cash and securities"),
    amount("receivables", "Receivables"),
    amount("inventory", "Inventory"),
    amount("current_assets", "Current assets"),
    amount("fixed_assets", "Plant and equipment, net"),
    amount("total_assets", "Total assets"),
    amount("payables", "Payables"),
    amount("short_term_debt", "Short-term debt"),
    amount("current_liabilities", "Current liabilities"),
    amount("long_term_debt", "Long-term debt"),
    amount("total_liabilities", "Total liabilities"),
    money("equity", "Equity"),
    money("retained_earnings", "Retained earnings"),
];

const PERIODS: Field = table("periods", "Years, oldest first", 1, 50, PERIOD);
const AVERAGE: Field = flag("average_balances", "Set a year's flows against its average balances");

const MOVES: &[Field] = &[
    choice("kind", "Kind", &[("purchase", "Bought"), ("sale", "Sold")]),
    count("units", "Units"),
    amount("price", "Price of one"),
];

pub const TOOLS: &[Tool] = &[
    Tool {
        name: "ratios",
        label: "Financial ratios",
        group: "Financial statements",
        about: "Reads each year's accounts for how easily the company pays its bills, how much it owes, how hard its assets work and what it earns.",
        source: "Penman, Financial Statement Analysis and Security Valuation; accruals as in Sloan (1996); sustainable growth as in Higgins (1977)",
        fields: &[PERIODS, AVERAGE],
        outputs: || {
            let group = |key: &str, label: &str,
            columns: &[(&str, &str, &str)]| out::table(key, label, &[&[("label", "Year", "text")], columns].concat());
            vec![
                group("profitability", "What it earns", &[
                    ("gross_margin", "Gross margin", "rate"),
                    ("ebitda_margin", "Before interest, tax and depreciation", "rate"),
                    ("operating_margin", "Operating margin", "rate"),
                    ("net_margin", "Net margin", "rate"), ("return_on_assets", "Return on assets", "rate"),
                    ("return_on_equity", "Return on equity", "rate"),
                    ("return_on_invested_capital", "Return on all money invested", "rate"),
                ]),
                out::lines("profitability", "Margins and return", ("label", "text"), &[("operating_margin", "Operating margin", "rate"), ("net_margin", "Net margin", "rate"), ("return_on_equity", "Return on equity", "rate")]),
                group("liquidity", "Can it pay its bills", &[
                    ("current_ratio", "Current assets to current liabilities", "number"),
                    ("quick_ratio", "Without the stock", "number"), ("cash_ratio", "Cash alone", "number"),
                    ("cash_flow_to_current_liabilities", "Cash from operations", "number"),
                    ("working_capital", "Working capital", "money"),
                ]),
                group("leverage", "How much it owes", &[
                    ("debt_to_equity", "Debt to equity", "number"), ("debt_to_assets", "Debt to assets", "rate"),
                    ("liabilities_to_assets", "All liabilities to assets", "rate"),
                    ("assets_to_equity", "Assets to equity", "number"),
                    ("net_debt_to_ebitda", "Net debt in years of EBITDA", "number"),
                    ("interest_cover", "Operating profit over interest", "number"),
                    ("cash_flow_to_debt", "Cash from operations to debt", "rate"),
                ]),
                group("efficiency", "How hard its assets work", &[
                    ("asset_turnover", "Sales to assets", "number"),
                    ("fixed_asset_turnover", "Sales to plant", "number"),
                    ("inventory_turnover", "Stock sold in a year, times", "number"),
                    ("receivables_turnover", "Customers' bills paid, times", "number"),
                    ("payables_turnover", "Own bills paid, times", "number"),
                ]),
                group("cash_conversion", "Days from paying to being paid", &[
                    ("days_in_stock", "In stock", "number"), ("days_to_be_paid", "Until customers pay", "number"),
                    ("days_to_pay", "Until it pays", "number"), ("cycle_in_days", "Days in between", "number"),
                ]),
                group("cash_and_accruals", "Is the profit in cash", &[
                    ("free_cash_flow", "Cash left after spending", "money"),
                    ("free_cash_flow_margin", "Of sales", "rate"), ("cash_flow_to_profit", "Cash to profit", "number"),
                    ("accruals_to_assets", "Profit not in cash, to assets", "rate"),
                    ("growth_of_operating_assets", "Growth of what the business holds", "rate"),
                ]),
                group("growth_it_can_pay_for", "Growth it can pay for itself", &[
                    ("part_of_profit_kept", "Profit kept", "rate"), ("sustainable_growth", "With debt in step", "rate"),
                    ("internal_growth", "Without more debt", "rate"),
                ]),
                group("per_share", "For one share", &[("earnings", "Earnings", "money"), ("book_value", "Book value", "money"), ("cash_flow", "Cash from operations", "money"), ("dividend", "Dividend", "money")]),
                group("market", "At the share price", &[
                    ("price_to_earnings", "Price to earnings", "number"),
                    ("price_to_book", "Price to book value", "number"), ("price_to_sales", "Price to sales", "number"),
                    ("ev_to_ebitda", "With debt, in years of EBITDA", "number"),
                    ("dividend_yield", "Dividend yield", "rate"),
                    ("free_cash_flow_yield", "Cash left, of the price", "rate"),
                ]),
            ]
        },
        defaults: || json!({"periods": years(), "average_balances": true}),
        run: |v, n| ratios(parse(v)?, n),
    },
    Tool {
        name: "dupont",
        label: "DuPont analysis",
        group: "Financial statements",
        about: "Splits the return on equity into margin, use of assets and debt, and further into tax and interest.",
        source: "The DuPont identity, in three and in five factors",
        fields: &[PERIODS, AVERAGE],
        outputs: || {
            vec![
                out::table("three_steps", "In three parts, which multiply to the return", &[
                    ("label", "Year", "text"), ("return_on_equity", "Return on equity", "rate"),
                    ("net_margin", "Net margin", "rate"), ("asset_turnover", "Sales to assets", "number"),
                    ("assets_to_equity", "Assets to equity", "number"),
                ]),
                out::table("five_steps", "In five parts", &[
                    ("label", "Year", "text"), ("return_on_equity", "Return on equity", "rate"),
                    ("kept_after_tax", "Kept after tax", "rate"),
                    ("kept_after_interest", "Kept after interest", "rate"),
                    ("operating_margin", "Operating margin", "rate"), ("asset_turnover", "Sales to assets", "number"),
                    ("assets_to_equity", "Assets to equity", "number"),
                ]),
                out::bars("three_steps", "Return on equity", "label", "return_on_equity", "rate"),
            ]
        },
        defaults: || json!({"periods": years(), "average_balances": false}),
        run: |v, n| dupont(parse(v)?, n),
    },
    Tool {
        name: "common_size",
        label: "Common size",
        group: "Financial statements",
        about: "Shows every line of the accounts as a share of revenue or of total assets, so years and companies can be compared.",
        source: "Penman, Financial Statement Analysis and Security Valuation",
        fields: &[PERIODS],
        outputs: || {
            vec![
                out::table("of_revenue", "Of revenue", &line_columns(&FLOWS)),
                out::table("of_total_assets", "Of all assets", &line_columns(&BALANCES)),
            ]
        },
        defaults: || json!({"periods": years()}),
        run: |v, n| common_size(parse(v)?, n),
    },
    Tool {
        name: "growth",
        label: "Growth",
        group: "Financial statements",
        about: "Shows how fast each line grew, year by year and on average, and how strongly profit moved with sales.",
        source: "Compound yearly growth; degrees of leverage as ratios of changes, as in Brealey, Myers and Allen, Principles of Corporate Finance",
        fields: &[PERIODS],
        outputs: || {
            vec![
                out::bars("yearly_on_average", "Growth a year, on average", "name", "growth", "rate"),
                out::table("growth", "Growth on the year before", &line_columns(&grown_lines())),
                out::table("leverage", "How strongly profit moved with sales", &[
                    ("label", "Year", "text"),
                    ("operating_leverage", "Operating profit, for each 1% of sales", "number"),
                    ("financial_leverage", "Net profit, for each 1% of operating profit", "number"),
                    ("total_leverage", "Net profit, for each 1% of sales", "number"),
                ]),
            ]
        },
        defaults: || json!({"periods": years()}),
        run: |v, n| growth(parse(v)?, n),
    },
    Tool {
        name: "scores",
        label: "Piotroski, Altman and Beneish scores",
        group: "Financial statements",
        about: "Three known tests of the accounts: is the company getting stronger, may it go bankrupt, and may its profit be made up.",
        source: "Piotroski (2000); Altman (1968, 1983, 1995); Beneish (1999)",
        fields: &[PERIODS],
        outputs: || {
            vec![
                out::told("piotroski.score", "Piotroski's score, of nine", "integer", "Nine yes-or-no tests of whether the company got stronger. 8 or 9 is strong, 0 or 1 is weak."),
                out::told("altman.listed_manufacturer.score", "Altman's score", "number", "For listed manufacturers. Below 1.81 bankruptcy is a real danger, above 2.99 the company looks safe."),
                out::told("altman.listed_manufacturer.zone", "Which means", "text", "Distress, grey or safe."),
                out::told("beneish.score", "Beneish's score", "number", "Above −1.78 the accounts look like those of companies that made up their profit."),
                out::one("beneish.likely_manipulator", "Looks made up", "boolean"),
                out::one("label", "Last year looked at", "text"),
                out::table("piotroski.tests", "Piotroski's nine tests", &[
                    ("name", "Test", "text"), ("what", "Passed if", "text"), ("now", "This year", "number"),
                    ("against", "Against", "number"), ("passed", "Passed", "boolean"),
                ]),
                out::told("altman.private_manufacturer.score", "Altman's score for private manufacturers", "number", "With book value in place of market value. Danger below 1.23, safe above 2.9."),
                out::one("altman.private_manufacturer.zone", "Which means", "text"),
                out::told("altman.other_companies.score", "Altman's score for all other companies", "number", "Without sales, which differ by trade. Danger below 1.1, safe above 2.6."),
                out::one("altman.other_companies.zone", "Which means", "text"),
                out::table("altman.parts", "What Altman's scores are made of", &[("name", "Part", "text"), ("value", "Value", "number")]),
                out::table("beneish.parts", "Beneish's eight signs", &[("what", "Sign", "text"), ("value", "Value", "number"), ("weight", "Weight", "number"), ("adds", "Adds", "number")]),
            ]
        },
        defaults: || json!({"periods": years()}),
        run: |v, n| scores(parse(v)?, n),
    },
    Tool {
        name: "operating_leverage",
        label: "Operating and financial leverage",
        group: "Financial statements",
        about: "Shows how much profit moves when sales do, given the fixed costs and the interest, and how much must be sold to break even.",
        source: "Brealey, Myers and Allen, Principles of Corporate Finance",
        fields: &[
            count("units", "Units sold"),
            amount("price", "Price of one"),
            amount("variable_cost", "Cost that comes with each"),
            amount("fixed_costs", "Fixed costs a year"),
            amount("interest", "Interest a year"),
            rate("tax", "Tax rate", 0.0, 0.9),
            count("shares", "Shares"),
        ],
        outputs: || {
            vec![
                out::told("operating_leverage", "Operating leverage", "number", "By how many percent operating profit moves when sales move by one."),
                out::told("financial_leverage", "Financial leverage", "number", "By how many percent profit after interest moves when operating profit moves by one."),
                out::told("total_leverage", "Both together", "number", "By how many percent net income moves when sales move by one."),
                out::one("break_even_units", "Units to break even", "number"),
                out::one("break_even_units_with_interest", "With the interest as well", "number"),
                out::told("margin_of_safety", "Sales can fall by", "rate", "Until the operating profit is gone."),
                out::one("contribution", "Left after the costs that come with each unit", "money"),
                out::one("ebit", "Operating profit", "money"),
                out::one("net_income", "Net income", "money"),
                out::one("earnings_per_share", "Earnings a share", "money"),
                out::lines("by_change_of_sales", "Profit when sales change", ("change", "rate"), &[("ebit", "Operating profit", "money"), ("net_income", "Net income", "money")]),
                out::steps(),
            ]
        },
        defaults: || json!(Leverage::default()),
        run: |v, n| leverage(parse(v)?, n),
    },
    Tool {
        name: "inventory",
        label: "Inventory: first in, last in, average",
        group: "Financial statements",
        about: "Follows the same purchases and sales by three rules for which goods leave first, and shows the profit and stock each one reports.",
        source: "IAS 2 for first in, first out and the weighted average; US GAAP (ASC 330) for last in, first out",
        fields: &[
            count("opening_units", "Units at the start"),
            amount("opening_cost", "Cost of one of them"),
            table("moves", "Purchases and sales, in order", 1, 500, MOVES),
            choice("system", "Stock is counted", &[("perpetual", "At every sale"), ("periodic", "Once, at the end")]),
            rate("tax", "Tax rate", 0.0, 0.9),
        ],
        outputs: || {
            vec![
                out::table("methods", "The three rules side by side", &[
                    ("label", "Rule", "text"), ("cost_of_goods_sold", "Cost of what was sold", "money"),
                    ("gross_profit", "Gross profit", "money"), ("tax_on_it", "Tax on it", "money"),
                    ("ending_inventory", "Stock left", "money"), ("ending_units", "Units left", "number"),
                ]),
                out::bars("methods", "Gross profit by each rule", "label", "gross_profit", "money"),
                out::told("last_in_first_out_reserve", "Reserve", "money", "How much less the stock is by last in, first out than by first in, first out."),
                out::one("sales", "Sales", "money"),
                out::one("goods_available", "Cost of all there was to sell", "money"),
                out::one("units_available", "Units there were to sell", "number"),
                out::table("by_sale", "Cost of each sale", &[
                    ("label", "Rule", "text"), ("row", "Row", "integer"), ("units", "Units", "number"),
                    ("cost_of_goods", "Cost", "money"), ("units_left", "Units left", "number"),
                    ("stock_left", "Stock left", "money"),
                ]),
                out::steps(),
            ]
        },
        defaults: || json!(Stock::default()),
        run: |v, n| inventory(parse(v)?, n),
    },
    Tool {
        name: "depreciation",
        label: "Depreciation",
        group: "Financial statements",
        about: "Writes an asset off in equal parts, faster at the start, or by the sum of the years, side by side.",
        source: "IAS 16; double declining balance is a factor of 2",
        fields: &[
            amount("cost", "Cost"),
            amount("salvage", "Value at the end"),
            YEARS.called("Years in use"),
            number("factor", "Declining balance: times the equal rate", 0.1, 10.0),
            flag("switch", "Go over to equal parts once that is more"),
        ],
        outputs: || {
            vec![
                out::table("years", "Written off each year", &[
                    ("year", "Year", "integer"), ("equal_parts", "Equal parts", "money"),
                    ("declining", "Declining balance", "money"), ("sum_of_years", "Sum of the years", "money"),
                    ("equal_parts_left", "Left: equal parts", "money"), ("declining_left", "Left: declining", "money"),
                    ("sum_of_years_left", "Left: sum of the years", "money"),
                ]),
                out::lines("years", "Value in the books at the end of each year", ("year", "integer"), &[
                    ("equal_parts_left", "Equal parts", "money"), ("declining_left", "Declining balance", "money"),
                    ("sum_of_years_left", "Sum of the years", "money"),
                ]),
                out::one("written_off_in_all", "Written off in all", "money"),
                out::one("declining_rate", "Rate of the declining balance", "rate"),
            ]
        },
        defaults: || json!(Asset::default()),
        run: |v, n| depreciation(parse(v)?, n),
    },
];

#[derive(Serialize, Deserialize, Clone, Default)]
struct Period {
    label: String,
    revenue: f64,
    cost_of_goods: f64,
    selling_costs: f64,
    depreciation: f64,
    ebit: f64,
    interest: f64,
    tax: f64,
    net_income: f64,
    operating_cash_flow: f64,
    capital_spending: f64,
    dividends: f64,
    shares: f64,
    price: f64,
    cash: f64,
    receivables: f64,
    inventory: f64,
    current_assets: f64,
    fixed_assets: f64,
    total_assets: f64,
    payables: f64,
    short_term_debt: f64,
    current_liabilities: f64,
    long_term_debt: f64,
    total_liabilities: f64,
    equity: f64,
    retained_earnings: f64,
}

#[derive(Deserialize)]
struct Books {
    periods: Vec<Period>,
    #[serde(default)]
    average_balances: bool,
}

/// Three years of a made-up company whose accounts tie together: equity moves
/// by profit less dividends, cash by the three cash flows.
fn years() -> Vec<Period> {
    let y = |label: &str, x: [f64; 26]| Period {
        label: label.into(),
        revenue: x[0],
        cost_of_goods: x[1],
        selling_costs: x[2],
        depreciation: x[3],
        ebit: x[4],
        interest: x[5],
        tax: x[6],
        net_income: x[7],
        operating_cash_flow: x[8],
        capital_spending: x[9],
        dividends: x[10],
        shares: x[11],
        price: x[12],
        cash: x[13],
        receivables: x[14],
        inventory: x[15],
        current_assets: x[16],
        fixed_assets: x[17],
        total_assets: x[18],
        payables: x[19],
        short_term_debt: x[20],
        current_liabilities: x[21],
        long_term_debt: x[22],
        total_liabilities: x[23],
        equity: x[24],
        retained_earnings: x[25],
    };
    vec![
        y(
            "Year 1",
            [
                1000.0, 600.0, 200.0, 50.0, 150.0, 20.0, 32.5, 97.5, 130.0, 80.0, 30.0, 100.0, 12.0, 100.0, 120.0,
                90.0, 320.0, 480.0, 850.0, 80.0, 30.0, 160.0, 250.0, 430.0, 420.0, 250.0,
            ],
        ),
        y(
            "Year 2",
            [
                1100.0, 649.0, 214.0, 55.0, 182.0, 19.0, 40.75, 122.25, 169.25, 90.0, 35.0, 100.0, 14.0, 128.25, 130.0,
                94.0, 362.25, 515.0, 927.25, 86.0, 30.0, 165.0, 235.0, 420.0, 507.25, 337.25,
            ],
        ),
        y(
            "Year 3",
            [
                1232.0, 714.56, 231.0, 60.0, 226.44, 17.0, 52.36, 157.08, 207.08, 100.0, 45.0, 100.0, 17.0, 175.33,
                142.0, 99.0, 426.33, 555.0, 1031.33, 93.0, 30.0, 172.0, 220.0, 412.0, 619.33, 449.33,
            ],
        ),
    ]
}

/// Not a number without something above 0 to divide by.
fn per(a: f64, b: f64) -> f64 {
    if b > 0.0 {
        a / b
    } else {
        f64::NAN
    }
}

fn mean(a: f64, b: f64) -> f64 {
    0.5 * (a + b)
}

impl Period {
    fn debt(&self) -> f64 {
        self.short_term_debt + self.long_term_debt
    }

    fn gross(&self) -> f64 {
        self.revenue - self.cost_of_goods
    }

    /// What the business itself holds: all but cash, less all but debt.
    fn operating_assets(&self) -> f64 {
        (self.total_assets - self.cash) - (self.total_liabilities - self.debt())
    }
}

const NOTHING: &str = "Ratios are empty where there is nothing above 0 to divide by.";

fn check(p: &[Period], notes: &mut Notes) {
    for y in p {
        let gap = y.total_assets - y.total_liabilities - y.equity;
        if gap.abs() > 0.005 * y.total_assets.max(1.0) {
            notes.remark(true, format!("The balance sheet of \"{}\" does not balance: assets are {gap:.2} away from liabilities and equity.", y.label));
        }
    }
}

/// From a row a year that holds groups of figures to a table a group, a row a
/// year in each.
fn by_group(rows: Vec<Value>) -> Value {
    let mut out = Map::new();
    for row in rows {
        let Value::Object(mut row) = row else { continue };
        let label = row.remove("label").unwrap_or_default();
        for (group, mut figures) in row {
            figures["label"] = label.clone();
            if let Value::Array(a) = out.entry(group).or_insert_with(|| json!([])) {
                a.push(figures);
            }
        }
    }
    Value::Object(out)
}

// ---- ratios ----------------------------------------------------------------

fn ratios(i: Books, notes: &mut Notes) -> Answer {
    check(&i.periods, notes);
    let rows: Vec<Value> = i
        .periods
        .iter()
        .enumerate()
        .map(|(k, p)| {
            let past = k.checked_sub(1).map(|k| &i.periods[k]).filter(|_| i.average_balances);
            // The balance a year's flow is set against.
            let on = |f: fn(&Period) -> f64| past.map_or(f(p), |q| mean(f(p), f(q)));
            let assets = on(|p| p.total_assets);
            let equity = on(|p| p.equity);
            let ebitda = p.ebit + p.depreciation;
            let days = |f: fn(&Period) -> f64, flow: f64| 365.0 * per(on(f), flow);
            let (stock, owed, owing) = (days(|p| p.inventory, p.cost_of_goods), days(|p| p.receivables, p.revenue), days(|p| p.payables, p.cost_of_goods));
            // A loss pays no tax: its rate says nothing of a normal year's.
            let tax = per(p.tax, p.net_income + p.tax).clamp(0.0, 1.0);
            let tax = if tax.is_nan() { 0.0 } else { tax };
            let kept = p.net_income - p.dividends;
            let mut row = json!({
                "label": p.label,
                "liquidity": {
                    "current_ratio": per(p.current_assets, p.current_liabilities),
                    "quick_ratio": per(p.cash + p.receivables, p.current_liabilities),
                    "cash_ratio": per(p.cash, p.current_liabilities),
                    "cash_flow_to_current_liabilities": per(p.operating_cash_flow, p.current_liabilities),
                    "working_capital": p.current_assets - p.current_liabilities,
                },
                "leverage": {
                    "debt_to_equity": per(p.debt(), p.equity),
                    "debt_to_assets": per(p.debt(), p.total_assets),
                    "liabilities_to_assets": per(p.total_liabilities, p.total_assets),
                    "assets_to_equity": per(p.total_assets, p.equity),
                    "net_debt_to_ebitda": per(p.debt() - p.cash, ebitda),
                    "interest_cover": per(p.ebit, p.interest),
                    "cash_flow_to_debt": per(p.operating_cash_flow, p.debt()),
                },
                "efficiency": {
                    "asset_turnover": per(p.revenue, assets),
                    "fixed_asset_turnover": per(p.revenue, on(|p| p.fixed_assets)),
                    "inventory_turnover": per(p.cost_of_goods, on(|p| p.inventory)),
                    "receivables_turnover": per(p.revenue, on(|p| p.receivables)),
                    "payables_turnover": per(p.cost_of_goods, on(|p| p.payables)),
                },
                "cash_conversion": {
                    "days_in_stock": stock, "days_to_be_paid": owed, "days_to_pay": owing,
                    "cycle_in_days": stock + owed - owing,
                },
                "profitability": {
                    "gross_margin": per(p.gross(), p.revenue),
                    "ebitda_margin": per(ebitda, p.revenue),
                    "operating_margin": per(p.ebit, p.revenue),
                    "net_margin": per(p.net_income, p.revenue),
                    "return_on_assets": per(p.net_income, assets),
                    "return_on_equity": per(p.net_income, equity),
                    "return_on_invested_capital": per(p.ebit * (1.0 - tax), on(|p| p.debt() + p.equity - p.cash)),
                },
                "cash_and_accruals": {
                    "free_cash_flow": p.operating_cash_flow - p.capital_spending,
                    "free_cash_flow_margin": per(p.operating_cash_flow - p.capital_spending, p.revenue),
                    "cash_flow_to_profit": per(p.operating_cash_flow, p.net_income),
                    // Sloan: profit not yet met by cash, the part that lasts least.
                    "accruals_to_assets": per(p.net_income - p.operating_cash_flow, assets),
                },
                "growth_it_can_pay_for": {
                    "part_of_profit_kept": per(kept, p.net_income),
                    // Kept profit over what was there before it: with debt in
                    // step (Higgins), and without any more debt.
                    "sustainable_growth": per(kept, p.equity - kept),
                    "internal_growth": per(kept, p.total_assets - kept),
                },
            });
            if let Some(q) = k.checked_sub(1).map(|k| &i.periods[k]) {
                let (a, b) = (p.operating_assets(), q.operating_assets());
                row["cash_and_accruals"]["growth_of_operating_assets"] = json!(per(a - b, mean(a, b)));
            }
            if p.shares > 0.0 {
                row["per_share"] = json!({
                    "earnings": p.net_income / p.shares, "book_value": p.equity / p.shares,
                    "cash_flow": p.operating_cash_flow / p.shares, "dividend": p.dividends / p.shares,
                });
                if p.price > 0.0 {
                    let cap = p.price * p.shares;
                    row["market"] = json!({
                        "price_to_earnings": per(cap, p.net_income), "price_to_book": per(cap, p.equity),
                        "price_to_sales": per(cap, p.revenue),
                        "ev_to_ebitda": per(cap + p.debt() - p.cash, ebitda), "dividend_yield": p.dividends / cap,
                        "free_cash_flow_yield": (p.operating_cash_flow - p.capital_spending) / cap,
                    });
                }
            }
            row
        })
        .collect();
    notes.when(rows.iter().any(has_null), NOTHING);
    Ok(by_group(rows))
}

fn dupont(i: Books, notes: &mut Notes) -> Answer {
    check(&i.periods, notes);
    let rows: Vec<Value> = i
        .periods
        .iter()
        .enumerate()
        .map(|(k, p)| {
            let past = k.checked_sub(1).map(|k| &i.periods[k]).filter(|_| i.average_balances);
            let assets = past.map_or(p.total_assets, |q| mean(p.total_assets, q.total_assets));
            let equity = past.map_or(p.equity, |q| mean(p.equity, q.equity));
            let before_tax = p.net_income + p.tax;
            // Signs cancel out in the product, so these may be below 0.
            let d = |a: f64, b: f64| if b == 0.0 { f64::NAN } else { a / b };
            let whole = per(p.net_income, equity);
            json!({
                "label": p.label,
                "three_steps": {"return_on_equity": whole, "net_margin": d(p.net_income, p.revenue), "asset_turnover": per(p.revenue, assets), "assets_to_equity": per(assets, equity)},
                "five_steps": {
                    "return_on_equity": whole, "kept_after_tax": d(p.net_income, before_tax),
                    "kept_after_interest": d(before_tax, p.ebit), "operating_margin": d(p.ebit, p.revenue),
                    "asset_turnover": per(p.revenue, assets), "assets_to_equity": per(assets, equity),
                },
            })
        })
        .collect();
    notes.when(rows.iter().any(has_null), NOTHING);
    Ok(by_group(rows))
}

/// A line of the accounts: its key, its name and where it is.
type Line = (&'static str, &'static str, fn(&Period) -> f64);

/// The columns of a table with a column a line.
fn line_columns(lines: &[Line]) -> Vec<(&'static str, &'static str, &'static str)> {
    std::iter::once(("label", "Year", "text")).chain(lines.iter().map(|(k, name, _)| (*k, *name, "rate"))).collect()
}

const FLOWS: [Line; 9] = [
    ("cost_of_goods", "Cost of goods", |p| p.cost_of_goods),
    ("gross_profit", "Gross profit", Period::gross),
    ("selling_costs", "Selling and office costs", |p| p.selling_costs),
    ("depreciation", "Depreciation", |p| p.depreciation),
    ("ebit", "Operating profit", |p| p.ebit),
    ("interest", "Interest", |p| p.interest),
    ("tax", "Tax", |p| p.tax),
    ("net_income", "Net income", |p| p.net_income),
    ("operating_cash_flow", "Cash from operations", |p| p.operating_cash_flow),
];

const BALANCES: [Line; 11] = [
    ("cash", "Cash", |p| p.cash),
    ("receivables", "Receivables", |p| p.receivables),
    ("inventory", "Inventory", |p| p.inventory),
    ("current_assets", "Current assets", |p| p.current_assets),
    ("fixed_assets", "Plant and equipment", |p| p.fixed_assets),
    ("payables", "Payables", |p| p.payables),
    ("current_liabilities", "Current liabilities", |p| p.current_liabilities),
    ("long_term_debt", "Long-term debt", |p| p.long_term_debt),
    ("total_liabilities", "Total liabilities", |p| p.total_liabilities),
    ("equity", "Equity", |p| p.equity),
    ("retained_earnings", "Retained earnings", |p| p.retained_earnings),
];

fn grown_lines() -> Vec<Line> {
    let ends: [Line; 2] = [("revenue", "Revenue", |p| p.revenue), ("total_assets", "Total assets", |p| p.total_assets)];
    [&ends[..1], &FLOWS, &ends[1..], &BALANCES].concat()
}

fn common_size(i: Books, notes: &mut Notes) -> Answer {
    check(&i.periods, notes);
    let of = |lines: &[Line], p: &Period, whole: f64| {
        lines.iter().map(|(k, _, f)| (k.to_string(), json!(per(f(p), whole)))).collect::<Map<_, _>>()
    };
    let rows: Vec<Value> =
        i.periods.iter().map(|p| json!({"label": p.label, "of_revenue": of(&FLOWS, p, p.revenue), "of_total_assets": of(&BALANCES, p, p.total_assets)})).collect();
    notes.when(rows.iter().any(has_null), "Shares are empty where there is no revenue or there are no assets.");
    Ok(by_group(rows))
}

fn growth(i: Books, notes: &mut Notes) -> Answer {
    check(&i.periods, notes);
    if i.periods.len() < 2 {
        return Err("Growth needs at least two years.".into());
    }
    let lines = grown_lines();
    let rows: Vec<Value> = i
        .periods
        .windows(2)
        .map(|w| {
            let change = |f: fn(&Period) -> f64| per(f(&w[1]) - f(&w[0]), f(&w[0]));
            let (sales, profit, net) = (change(|p| p.revenue), change(|p| p.ebit), change(|p| p.net_income));
            let d = |a: f64, b: f64| if b.abs() < 1e-12 { f64::NAN } else { a / b };
            json!({
                "label": w[1].label,
                "growth": lines.iter().map(|(k, _, f)| (k.to_string(), json!(change(*f)))).collect::<Map<_, _>>(),
                "leverage": {"operating_leverage": d(profit, sales), "financial_leverage": d(net, profit), "total_leverage": d(net, sales)},
            })
        })
        .collect();
    let (first, last, n) = (&i.periods[0], &i.periods[i.periods.len() - 1], (i.periods.len() - 1) as f64);
    let average: Vec<Value> = lines
        .iter()
        .map(|(_, name, f)| json!({"name": name, "growth": if f(first) > 0.0 && f(last) > 0.0 { (f(last) / f(first)).powf(1.0 / n) - 1.0 } else { f64::NAN }}))
        .collect();
    notes.when(
        rows.iter().chain(&average).any(has_null),
        "Growth is empty where a line starts at or below 0, or did not move.",
    );
    let mut out = by_group(rows);
    out["yearly_on_average"] = json!(average);
    Ok(out)
}

// ---- scores ----------------------------------------------------------------

fn scores(i: Books, notes: &mut Notes) -> Answer {
    check(&i.periods, notes);
    let p = &i.periods;
    let now = &p[p.len() - 1];
    let mut out = json!({"label": now.label, "altman": altman(now, notes)});
    if let [.., before, now] = &p[..] {
        out["piotroski"] = piotroski(p.len().checked_sub(3).map(|k| &p[k]), before, now, notes);
        out["beneish"] = beneish(before, now, notes);
    } else {
        notes.add("Piotroski's and Beneish's scores compare two years; only one was given.");
        out["piotroski"] = Value::Null;
        out["beneish"] = Value::Null;
    }
    Ok(out)
}

fn altman(p: &Period, notes: &mut Notes) -> Value {
    let a = p.total_assets;
    let x = [per(p.current_assets - p.current_liabilities, a), per(p.retained_earnings, a), per(p.ebit, a)];
    let (market, book, sales) =
        (per(p.price * p.shares, p.total_liabilities), per(p.equity, p.total_liabilities), per(p.revenue, a));
    let zone = |z: f64, low: f64, high: f64| {
        if z.is_nan() {
            Value::Null
        } else {
            json!(if z < low {
                "distress"
            } else if z > high {
                "safe"
            } else {
                "grey"
            })
        }
    };
    let score = |w: [f64; 5], x4: f64, low: f64, high: f64| {
        let z = w[0] * x[0] + w[1] * x[1] + w[2] * x[2] + w[3] * x4 + if w[4] == 0.0 { 0.0 } else { w[4] * sales };
        json!({"score": z, "zone": zone(z, low, high), "distress_below": low, "safe_above": high})
    };
    notes.when(a <= 0.0 || p.total_liabilities <= 0.0, "Altman's score needs assets and liabilities.");
    let listed = if p.price > 0.0 && p.shares > 0.0 {
        score([1.2, 1.4, 3.3, 0.6, 0.999], market, 1.81, 2.99)
    } else {
        notes.add("Altman's score for listed companies needs a share price and the number of shares.");
        Value::Null
    };
    json!({
        "listed_manufacturer": listed,
        "private_manufacturer": score([0.717, 0.847, 3.107, 0.420, 0.998], book, 1.23, 2.9),
        "other_companies": score([6.56, 3.26, 6.72, 1.05, 0.0], book, 1.1, 2.6),
        "parts": [
            {"name": "Working capital to assets", "value": x[0]},
            {"name": "Retained earnings to assets", "value": x[1]},
            {"name": "Operating profit to assets", "value": x[2]},
            {"name": "Market value to liabilities", "value": market},
            {"name": "Book value to liabilities", "value": book},
            {"name": "Sales to assets", "value": sales},
        ],
    })
}

/// Piotroski sets a year's flows against the assets at its start. For the year
/// before that takes a third balance sheet; without one, both years use the
/// assets at their end.
fn piotroski(older: Option<&Period>, before: &Period, now: &Period, notes: &mut Notes) -> Value {
    let (base_now, base_before) = match older {
        Some(o) => (before.total_assets, o.total_assets),
        None => {
            notes.remark(
                true,
                "With two years only, Piotroski's score uses assets at the end of each year instead of at its start.",
            );
            (now.total_assets, before.total_assets)
        }
    };
    let roa = (per(now.net_income, base_now), per(before.net_income, base_before));
    let cash = per(now.operating_cash_flow, base_now);
    let debt = |p: &Period| per(p.long_term_debt, p.total_assets);
    let current = |p: &Period| per(p.current_assets, p.current_liabilities);
    let margin = |p: &Period| per(p.gross(), p.revenue);
    let turn = (per(now.revenue, base_now), per(before.revenue, base_before));
    let tests: [(&str, &str, f64, f64, bool); 9] = [
        ("Profit", "return on assets above 0", roa.0, 0.0, roa.0 > 0.0),
        ("Cash", "cash from operations above 0", cash, 0.0, cash > 0.0),
        ("Better profit", "return on assets higher than the year before", roa.0, roa.1, roa.0 > roa.1),
        ("Profit in cash", "cash from operations higher than profit", cash, roa.0, cash > roa.0),
        ("Less debt", "long-term debt to assets lower", debt(now), debt(before), debt(now) < debt(before)),
        ("Easier to pay bills", "current ratio higher", current(now), current(before), current(now) > current(before)),
        (
            "No new shares",
            "no more shares than the year before",
            now.shares,
            before.shares,
            now.shares <= before.shares,
        ),
        ("Better margin", "gross margin higher", margin(now), margin(before), margin(now) > margin(before)),
        ("Assets work harder", "sales to assets higher", turn.0, turn.1, turn.0 > turn.1),
    ];
    notes.when(
        tests.iter().any(|t| !t.2.is_finite() || !t.3.is_finite()),
        "A test of Piotroski's that lacks its figures counts as not passed.",
    );
    json!({
        "score": tests.iter().filter(|t| t.4).count(),
        "out_of": 9,
        "tests": tests.iter().map(|(name, what, a, b, ok)| json!({"name": name, "what": what, "now": a, "against": b, "passed": ok})).collect::<Vec<_>>(),
    })
}

/// The eight-variable model. Accruals are taken from the cash flow statement,
/// as is usual since such statements exist, and not from balance sheet changes.
fn beneish(before: &Period, now: &Period, notes: &mut Notes) -> Value {
    let rise = |f: &dyn Fn(&Period) -> f64| per(f(now), f(before));
    let fall = |f: &dyn Fn(&Period) -> f64| per(f(before), f(now));
    let other = |p: &Period| 1.0 - per(p.current_assets + p.fixed_assets, p.total_assets);
    // No other assets in either year: nothing was moved into them.
    let quality = if other(now).abs() < 1e-12 && other(before).abs() < 1e-12 { 1.0 } else { rise(&other) };
    let parts = [
        ("receivables", "Receivables to sales, over the year before", 0.920, rise(&|p| per(p.receivables, p.revenue))),
        ("gross_margin", "Gross margin of the year before, over this one", 0.528, fall(&|p| per(p.gross(), p.revenue))),
        ("asset_quality", "Assets that are neither current nor plant, over the year before", 0.404, quality),
        ("sales_growth", "Sales over the year before", 0.892, rise(&|p| p.revenue)),
        (
            "depreciation",
            "Rate of depreciation of the year before, over this one",
            0.115,
            fall(&|p| per(p.depreciation, p.depreciation + p.fixed_assets)),
        ),
        (
            "selling_costs",
            "Selling and office costs to sales, over the year before",
            -0.172,
            rise(&|p| per(p.selling_costs, p.revenue)),
        ),
        (
            "leverage",
            "Debt and current liabilities to assets, over the year before",
            -0.327,
            rise(&|p| per(p.long_term_debt + p.current_liabilities, p.total_assets)),
        ),
        (
            "accruals",
            "Profit not met by cash, to assets",
            4.679,
            per(now.net_income - now.operating_cash_flow, now.total_assets),
        ),
    ];
    let score = parts.iter().fold(-4.84, |s, p| s + p.2 * p.3);
    notes.when(
        !score.is_finite(),
        "Beneish's score is empty: one of its eight figures has nothing above 0 to divide by.",
    );
    json!({
        "score": score,
        "likely_manipulator": if score.is_finite() { json!(score > -1.78) } else { Value::Null },
        "threshold": -1.78,
        "parts": parts.iter().map(|(k, what, w, x)| json!({"name": k, "what": what, "weight": w, "value": x, "adds": w * x})).collect::<Vec<_>>(),
    })
}

// ---- leverage, stock and plant ---------------------------------------------

#[derive(Serialize, Deserialize)]
struct Leverage {
    units: f64,
    price: f64,
    variable_cost: f64,
    fixed_costs: f64,
    interest: f64,
    tax: f64,
    shares: f64,
}

impl Default for Leverage {
    fn default() -> Self {
        Self {
            units: 1_000.0,
            price: 10.0,
            variable_cost: 6.0,
            fixed_costs: 2_000.0,
            interest: 500.0,
            tax: 0.25,
            shares: 100.0,
        }
    }
}

fn leverage(i: Leverage, notes: &mut Notes) -> Answer {
    let each = i.price - i.variable_cost;
    let selling = |units: f64| {
        let left = units * each;
        let ebit = left - i.fixed_costs;
        let before = ebit - i.interest;
        (left, ebit, before - (before * i.tax).max(0.0))
    };
    let (left, ebit, net) = selling(i.units);
    let before = ebit - i.interest;
    notes.when(
        ebit <= 0.0 || before <= 0.0,
        "Without a profit a change in percent means nothing, so the degree of leverage is empty.",
    );
    notes.when(each <= 0.0, "Each unit costs more than it brings in: no number of them breaks even.");
    notes.when(i.shares == 0.0, "Without shares there are no earnings a share.");
    let even = per(i.fixed_costs, each);
    let moved: Vec<Value> = around(0.0, 0.1, 3)
        .into_iter()
        .map(|c| {
            let (_, e, n) = selling(i.units * (1.0 + c));
            json!({"change": c, "ebit": e, "net_income": n})
        })
        .collect();
    Ok(json!({
        "contribution": left,
        "ebit": ebit,
        "net_income": net,
        "earnings_per_share": per(net, i.shares),
        "operating_leverage": per(left, ebit),
        "financial_leverage": if ebit > 0.0 { per(ebit, before) } else { f64::NAN },
        "total_leverage": if ebit > 0.0 { per(left, before) } else { f64::NAN },
        "break_even_units": even,
        "break_even_units_with_interest": per(i.fixed_costs + i.interest, each),
        "margin_of_safety": 1.0 - per(even, i.units),
        "by_change_of_sales": moved,
        "steps": [
            step("Contribution", "units × (price − variable cost)", left),
            step("Operating profit", "contribution − fixed costs", ebit),
            step("Operating leverage", "contribution / operating profit", per(left, ebit)),
            step("Financial leverage", "operating profit / (operating profit − interest)", if ebit > 0.0 { per(ebit, before) } else { f64::NAN }),
        ],
    }))
}

#[derive(Serialize, Deserialize, Clone)]
struct Move {
    kind: String,
    units: f64,
    price: f64,
}

#[derive(Serialize, Deserialize)]
struct Stock {
    opening_units: f64,
    opening_cost: f64,
    moves: Vec<Move>,
    system: String,
    tax: f64,
}

impl Default for Stock {
    fn default() -> Self {
        let m = |kind: &str, units, price| Move { kind: kind.into(), units, price };
        Self {
            opening_units: 100.0,
            opening_cost: 10.0,
            moves: vec![
                m("purchase", 200.0, 11.0),
                m("sale", 150.0, 20.0),
                m("purchase", 100.0, 13.0),
                m("sale", 120.0, 21.0),
            ],
            system: "perpetual".into(),
            tax: 0.25,
        }
    }
}

fn inventory(i: Stock, notes: &mut Notes) -> Answer {
    let mut moves: Vec<(usize, Move)> = i.moves.iter().cloned().enumerate().map(|(k, m)| (k + 1, m)).collect();
    if i.system == "periodic" {
        // Counted at the end only: every purchase is there before any sale.
        moves.sort_by_key(|(_, m)| m.kind != "purchase");
    }
    let bought: f64 = i.opening_units + moves.iter().filter(|m| m.1.kind == "purchase").map(|m| m.1.units).sum::<f64>();
    let goods = i.opening_units * i.opening_cost
        + moves.iter().filter(|m| m.1.kind == "purchase").map(|m| m.1.units * m.1.price).sum::<f64>();
    let sales: f64 = moves.iter().filter(|m| m.1.kind == "sale").map(|m| m.1.units * m.1.price).sum();
    let dust = 1e-9 * bought.max(1.0);

    let (mut methods, mut costs, mut by_sale) = (Vec::new(), Vec::new(), Vec::new());
    for (name, label) in [
        ("first_in_first_out", "First in, first out"),
        ("last_in_first_out", "Last in, first out"),
        ("average", "Weighted average"),
    ] {
        // Goods in stock, (units, cost of one), the oldest first.
        let mut stock: Vec<(f64, f64)> = vec![(i.opening_units, i.opening_cost)];
        let mut cost = 0.0;
        for (row, m) in &moves {
            if m.kind == "purchase" {
                stock.push((m.units, m.price));
                if name == "average" {
                    let units: f64 = stock.iter().map(|s| s.0).sum();
                    let value: f64 = stock.iter().map(|s| s.0 * s.1).sum();
                    stock = vec![(units, if units > 0.0 { value / units } else { 0.0 })];
                }
                continue;
            }
            let (mut left, mut out) = (m.units, 0.0);
            while left > dust {
                stock.retain(|s| s.0 > 0.0);
                let next = if name == "last_in_first_out" { stock.last_mut() } else { stock.first_mut() };
                let Some(s) = next else {
                    return Err(format!("Purchases and sales, row {row}: more is sold than there is in stock."));
                };
                let taken = left.min(s.0);
                out += taken * s.1;
                s.0 -= taken;
                left -= taken;
            }
            cost += out;
            by_sale.push(json!({
                "label": label, "row": row, "units": m.units, "cost_of_goods": out,
                "units_left": stock.iter().map(|s| s.0).sum::<f64>(),
                "stock_left": stock.iter().map(|s| s.0 * s.1).sum::<f64>(),
            }));
        }
        costs.push(cost);
        methods.push(json!({
            "name": name, "label": label, "cost_of_goods_sold": cost,
            "ending_inventory": stock.iter().map(|s| s.0 * s.1).sum::<f64>(),
            "ending_units": stock.iter().map(|s| s.0).sum::<f64>(), "gross_profit": sales - cost,
            "tax_on_it": ((sales - cost) * i.tax).max(0.0),
        }));
    }
    let reserve = costs[1] - costs[0];
    notes.remark(sales == 0.0, "Nothing is sold for money, so gross profit is only the cost.");
    Ok(json!({
        "sales": sales,
        "goods_available": goods,
        "units_available": bought,
        "methods": methods,
        "by_sale": by_sale,
        "last_in_first_out_reserve": reserve,
        "steps": [step("Reserve", "stock by first in, first out − stock by last in, first out", reserve)],
    }))
}

#[derive(Serialize, Deserialize)]
struct Asset {
    cost: f64,
    salvage: f64,
    years: usize,
    factor: f64,
    switch: bool,
}

impl Default for Asset {
    fn default() -> Self {
        Self { cost: 10_000.0, salvage: 1_000.0, years: 5, factor: 2.0, switch: true }
    }
}

fn depreciation(i: Asset, notes: &mut Notes) -> Answer {
    if i.salvage > i.cost {
        return Err("The value at the end is above the cost, so there is nothing to write off.".into());
    }
    let n = i.years as f64;
    let whole = i.cost - i.salvage;
    let share = (i.factor / n).min(1.0);
    let mut book = [i.cost; 3];
    let mut rows = Vec::with_capacity(i.years);
    for t in 0..i.years {
        let left = (i.years - t) as f64;
        let falling = book[1] * share;
        let falling = if i.switch { falling.max((book[1] - i.salvage) / left) } else { falling };
        // Never below what it is worth at the end.
        let off = [whole / n, falling.min(book[1] - i.salvage), whole * left / (n * (n + 1.0) / 2.0)];
        book.iter_mut().zip(off).for_each(|(b, o)| *b -= o);
        rows.push(json!({
            "year": t + 1, "equal_parts": off[0], "declining": off[1], "sum_of_years": off[2],
            "equal_parts_left": book[0], "declining_left": book[1], "sum_of_years_left": book[2],
        }));
    }
    notes.remark(
        book[1] > i.salvage + 1e-6 * i.cost,
        "The declining balance does not reach the value at the end; going over to equal parts would.",
    );
    Ok(json!({"written_off_in_all": whole, "declining_rate": share, "years": rows}))
}

#[cfg(test)]
mod tests {
    use super::super::run;
    use super::super::tests::{close, get, near};
    use super::*;

    #[test]
    fn the_example_ties_together() {
        let y = years();
        for p in &y {
            near(p.total_assets, p.total_liabilities + p.equity, 1e-9);
            near(p.revenue - p.cost_of_goods - p.selling_costs - p.depreciation, p.ebit, 1e-9);
            near(p.ebit - p.interest - p.tax, p.net_income, 1e-9);
        }
        for w in y.windows(2) {
            near(w[1].equity - w[0].equity, w[1].net_income - w[1].dividends, 1e-9);
            let borrowed = w[1].debt() - w[0].debt();
            let other = |p: &Period| p.total_liabilities - p.debt() - p.payables;
            near(
                w[1].cash - w[0].cash,
                w[1].operating_cash_flow - w[1].capital_spending - w[1].dividends + borrowed + other(&w[1])
                    - other(&w[0]),
                1e-9,
            );
        }
    }

    #[test]
    fn ratios_by_hand() {
        let v = run("ratios", json!({"average_balances": false})).unwrap();
        let p = |group: &str| v[group][0].clone();
        close(&p("liquidity"), "current_ratio", 2.0, 1e-12); // 320 / 160
        close(&p("liquidity"), "quick_ratio", 220.0 / 160.0, 1e-12);
        close(&p("leverage"), "debt_to_equity", 280.0 / 420.0, 1e-12);
        close(&p("leverage"), "interest_cover", 7.5, 1e-12);
        close(&p("profitability"), "gross_margin", 0.4, 1e-12);
        // Stock 90/600, receivables 120/1000 and payables 80/600 of a year.
        close(&p("cash_conversion"), "cycle_in_days", 365.0 * (0.15 + 0.12 - 80.0 / 600.0), 1e-9);
        close(&p("cash_and_accruals"), "accruals_to_assets", -32.5 / 850.0, 1e-12);
        close(&p("market"), "price_to_earnings", 1200.0 / 97.5, 1e-12);
        // Kept 67.5 on 352.5 there before; and the same from ROE b/(1 − ROE b).
        close(&p("growth_it_can_pay_for"), "sustainable_growth", 67.5 / 352.5, 1e-12);
        let roe_kept = 97.5 / 420.0 * (67.5 / 97.5);
        close(&p("growth_it_can_pay_for"), "sustainable_growth", roe_kept / (1.0 - roe_kept), 1e-12);
        // Against average balances: 1100 / ((850 + 927.25)/2).
        let v = run("ratios", json!({})).unwrap();
        close(&v["efficiency"][1], "asset_turnover", 1100.0 / 888.625, 1e-12);
    }

    #[test]
    fn odd_accounts_are_named() {
        let v = run("ratios", json!({"periods": [{"label": "A"}]})).unwrap();
        assert!(v["note"].as_str().unwrap().contains("nothing above 0"));
        let v = run("ratios", json!({"periods": [{"label": "A", "total_assets": 100, "equity": 50}]})).unwrap();
        assert!(v["note"].as_str().unwrap().contains("does not balance"));
    }

    #[test]
    fn the_parts_of_the_return_multiply_to_it() {
        let product = |row: &Value| {
            row.as_object()
                .unwrap()
                .iter()
                .filter(|(k, _)| *k != "return_on_equity")
                .filter_map(|(_, x)| x.as_f64())
                .product::<f64>()
        };
        for average in [true, false] {
            let v = run("dupont", json!({"average_balances": average})).unwrap();
            for row in ["three_steps", "five_steps"].iter().flat_map(|k| v[*k].as_array().unwrap()) {
                near(product(row), get(row, "return_on_equity"), 1e-12);
            }
        }
        // A loss as well.
        let loss = json!({"periods": [{"label": "A", "revenue": 100, "ebit": -20, "interest": 5, "tax": 0, "net_income": -25, "total_assets": 200, "total_liabilities": 100, "equity": 100}]});
        let v = run("dupont", loss).unwrap();
        near(product(&v["five_steps"][0]), -0.25, 1e-12);
    }

    #[test]
    fn shares_and_growth_by_hand() {
        let v = run("common_size", json!({})).unwrap();
        close(&v["of_revenue"][0], "ebit", 0.15, 1e-12);
        near(get(&v["of_total_assets"][0], "total_liabilities") + get(&v["of_total_assets"][0], "equity"), 1.0, 1e-12);
        let v = run("growth", json!({})).unwrap();
        close(&v["growth"][0], "revenue", 0.1, 1e-12);
        // Sales up 10%, operating profit 182/150 − 1 = 21.33%: 2.1333 times.
        close(&v["leverage"][0], "operating_leverage", (182.0 / 150.0 - 1.0) / 0.1, 1e-9);
        close(&v["yearly_on_average"][0], "growth", 1.232_f64.sqrt() - 1.0, 1e-12);
        assert!(run("growth", json!({"periods": [{"label": "A"}]})).is_err());
    }

    #[test]
    fn altman_by_hand() {
        // Working capital 20, kept profit 30, EBIT 10 and sales 150 on assets
        // of 100; market value 200, book value 60, liabilities 40.
        let one = json!({"periods": [{
            "label": "A", "revenue": 150, "ebit": 10, "shares": 10, "price": 20, "current_assets": 50,
            "current_liabilities": 30,
            "total_assets": 100, "total_liabilities": 40, "equity": 60, "retained_earnings": 30,
        }]});
        let v = run("scores", one).unwrap();
        let a = &v["altman"];
        close(&a["listed_manufacturer"], "score", 1.2 * 0.2 + 1.4 * 0.3 + 3.3 * 0.1 + 0.6 * 5.0 + 0.999 * 1.5, 1e-12);
        close(
            &a["private_manufacturer"],
            "score",
            0.717 * 0.2 + 0.847 * 0.3 + 3.107 * 0.1 + 0.42 * 1.5 + 0.998 * 1.5,
            1e-12,
        );
        close(&a["other_companies"], "score", 6.56 * 0.2 + 3.26 * 0.3 + 6.72 * 0.1 + 1.05 * 1.5, 1e-12);
        assert_eq!(a["listed_manufacturer"]["zone"], "safe");
        assert!(v["piotroski"].is_null() && v["note"].as_str().unwrap().contains("only one"));
    }

    #[test]
    fn a_company_that_stands_still_scores_no_change() {
        // Every index of Beneish's is 1 and accruals 0, so the score is the sum
        // of the weights: −4.84 + 0.920 + 0.528 + 0.404 + 0.892 + 0.115 − 0.172 − 0.327 = −2.48.
        let mut p = years()[0].clone();
        p.operating_cash_flow = p.net_income;
        let v = run("scores", json!({"periods": [p, p, p]})).unwrap();
        close(&v["beneish"], "score", -2.48, 1e-12);
        assert_eq!(v["beneish"]["likely_manipulator"], false);
        // Of Piotroski's nine: profit, cash and no new shares.
        assert_eq!(v["piotroski"]["score"], 3);
    }

    #[test]
    fn piotroski_by_hand() {
        // Year 3 of the example, against assets at the start of each year:
        // profit 157.08/927.25 = 16.9% against 122.25/850 = 14.4%, cash 22.3%;
        // long-term debt 21.3% of assets, was 25.3%; current ratio 2.48, was
        // 2.20; same shares; gross margin 42%, was 41%; sales to assets 1.329,
        // was 1.294. All nine pass.
        let v = run("scores", json!({})).unwrap();
        assert_eq!(v["piotroski"]["score"], 9);
        close(&v["piotroski"]["tests"][2], "against", 122.25 / 850.0, 1e-12);
        close(&v["piotroski"]["tests"][8], "now", 1232.0 / 927.25, 1e-12);
        let two = run("scores", json!({"periods": years()[1..]})).unwrap();
        close(&two["piotroski"]["tests"][0], "now", 157.08 / 1031.33, 1e-12);
        assert!(two["note"].as_str().unwrap().contains("two years only"));
    }

    #[test]
    fn leverage_by_hand() {
        // 1000·4 = 4000 less 2000 fixed is 2000: 2 times. 2000/1500 = 1.333.
        let v = run("operating_leverage", json!({})).unwrap();
        close(&v, "operating_leverage", 2.0, 1e-12);
        close(&v, "financial_leverage", 4.0 / 3.0, 1e-12);
        close(&v, "break_even_units", 500.0, 1e-9);
        // Tenth more sales: operating profit up by 2 times that, net by 2.667.
        let up = &v["by_change_of_sales"][4];
        near(get(up, "ebit") / 2000.0 - 1.0, 0.2, 1e-12);
        near(get(up, "net_income") / get(&v, "net_income") - 1.0, 0.1 * get(&v, "total_leverage"), 1e-12);
        let v = run("operating_leverage", json!({"variable_cost": 12})).unwrap();
        assert!(v["break_even_units"].is_null() && v["note"].is_string());
    }

    #[test]
    fn stock_by_hand() {
        // 100 at 10 and 200 at 11, 150 sold: first in 100·10 + 50·11 = 1550;
        // last in 150·11 = 1650. Then 100 at 13 and 120 sold: first in
        // 120·11 = 1320; last in 100·13 + 20·11 = 1520.
        let v = run("inventory", json!({})).unwrap();
        let m = |k: usize| &v["methods"][k];
        close(m(0), "cost_of_goods_sold", 2870.0, 1e-9);
        close(m(1), "cost_of_goods_sold", 3170.0, 1e-9);
        // Average 3200/300 = 10.6667: 1600, then (1600 + 1300)/250 = 11.6: 1392.
        close(m(2), "cost_of_goods_sold", 2992.0, 1e-9);
        for k in 0..3 {
            near(get(m(k), "cost_of_goods_sold") + get(m(k), "ending_inventory"), get(&v, "goods_available"), 1e-9);
            close(m(k), "ending_units", 130.0, 1e-9);
        }
        close(&v, "last_in_first_out_reserve", 300.0, 1e-9);
        // Counted once: 270 sold of 400. Last in 100·13 + 170·11 = 3170; first
        // in 1000 + 170·11 = 2870; average 270·4500/400 = 3037.5.
        let v = run("inventory", json!({"system": "periodic"})).unwrap();
        close(&v["methods"][0], "cost_of_goods_sold", 2870.0, 1e-9);
        close(&v["methods"][2], "cost_of_goods_sold", 3037.5, 1e-9);
        let short = json!({"opening_units": 0, "moves": [{"kind": "sale", "units": 1}]});
        assert!(run("inventory", short).unwrap_err().contains("more is sold"));
    }

    #[test]
    fn depreciation_by_hand() {
        // 40% of 10000, 6000, 3600 and 2160; then what is left above 1000.
        let v = run("depreciation", json!({})).unwrap();
        for (t, off) in [4000.0, 2400.0, 1440.0, 864.0, 296.0].into_iter().enumerate() {
            close(&v["years"][t], "declining", off, 1e-9);
            close(&v["years"][t], "equal_parts", 1800.0, 1e-9);
            close(&v["years"][t], "sum_of_years", 9000.0 * (5 - t) as f64 / 15.0, 1e-9);
        }
        for k in ["equal_parts_left", "declining_left", "sum_of_years_left"] {
            close(&v["years"][4], k, 1000.0, 1e-9);
        }
        let v = run("depreciation", json!({"salvage": 0, "switch": false})).unwrap();
        close(&v["years"][4], "declining_left", 10_000.0 * 0.6_f64.powi(5), 1e-9);
        assert!(v["note"].as_str().unwrap().contains("does not reach"));
        assert!(run("depreciation", json!({"salvage": 20_000})).is_err());
    }
}
