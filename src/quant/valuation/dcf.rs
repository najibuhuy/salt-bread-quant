//! What a company is worth by itself: its cost of capital, discounted cash
//! flows both ways round, dividends, residual income and Graham's rules.

use super::super::math::{self, Rng};
use super::tool::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const PEERS: &[Field] = &[
    text("name", "Company"),
    number("beta", "Beta", -10.0, 10.0),
    amount("debt", "Debt"),
    amount("equity", "Market value"),
    rate("tax", "Tax rate", 0.0, 0.9),
];

const FORECAST: [Field; 19] = [
    amount("revenue", "Revenue, last year"),
    YEARS,
    rates("growth", "Revenue growth, by year (the last carries on)", -0.99, 10.0),
    rates("margin", "Operating margin, by year (the last carries on)", -10.0, 1.0)
        .about("Operating profit, before interest and tax, over revenue."),
    rate("tax", "Tax rate", 0.0, 0.9),
    rate("depreciation", "Depreciation, of revenue", 0.0, 1.0),
    rate("capex", "Capital spending, of revenue", 0.0, 5.0),
    rate("working_capital", "Working capital, of added revenue", -2.0, 5.0)
        .about("Money tied up in stock and unpaid bills for each unit of new sales."),
    rate("wacc", "Discount rate (WACC)", -0.5, 2.0)
        .about("The weighted average cost of capital: what the company's lenders and shareholders ask a year."),
    choice(
        "terminal",
        "Value after the last year",
        &[("growth", "By steady growth"), ("multiple", "By a multiple of EBITDA")],
    ),
    rate("terminal_growth", "Growth after the last year", -0.5, 0.5).when("terminal", &["growth"]),
    number("exit_multiple", "Multiple of EBITDA at the end", 0.0, 1_000.0)
        .about("Profit before interest, tax, depreciation and amortisation: roughly the cash the business makes.")
        .when("terminal", &["multiple"]),
    flag("mid_year", "Cash arrives in the middle of the year"),
    amount("debt", "Debt"),
    amount("cash", "Cash"),
    amount("preferred", "Preferred stock"),
    amount("minorities", "Minority interests"),
    count("shares", "Shares, diluted"),
    amount("price", "Share price today").optional(),
];

const DCF: &[Field] = &{
    let f = FORECAST;
    [
        f[0],
        f[1],
        f[2],
        f[3],
        f[4],
        f[5],
        f[6],
        f[7],
        f[8],
        f[9],
        f[10],
        f[11],
        f[12],
        f[13],
        f[14],
        f[15],
        f[16],
        f[17],
        f[18],
        rate("wacc_step", "Table: step of the discount rate", 0.0001, 0.1),
        rate("terminal_growth_step", "Table: step of the later growth", 0.0001, 0.1).when("terminal", &["growth"]),
        number("multiple_step", "Table: step of the multiple", 0.01, 50.0).when("terminal", &["multiple"]),
        rate("growth_step", "Table: step of growth", 0.0001, 0.5),
        rate("margin_step", "Table: step of the margin", 0.0001, 0.5),
    ]
};

const REVERSE: &[Field] = &{
    let f = FORECAST;
    // Everything but the growth, which is what is asked for.
    [
        price("price", "Share price to explain"),
        f[0],
        f[1],
        f[3],
        f[4],
        f[5],
        f[6],
        f[7],
        f[8],
        f[9],
        f[10],
        f[11],
        f[12],
        f[13],
        f[14],
        f[15],
        f[16],
        f[17],
    ]
};

const SIMULATED: &[Field] = &{
    let f = FORECAST;
    [
        f[0],
        f[1],
        f[2],
        f[3],
        f[4],
        f[5],
        f[6],
        f[7],
        f[8],
        f[9],
        f[10],
        f[11],
        f[12],
        f[13],
        f[14],
        f[15],
        f[16],
        f[17],
        f[18],
        rate("growth_sd", "Uncertainty of growth", 0.0, 1.0),
        rate("margin_sd", "Uncertainty of the margin", 0.0, 1.0),
        rate("wacc_sd", "Uncertainty of the discount rate", 0.0, 0.5),
        rate("terminal_growth_sd", "Uncertainty of the later growth", 0.0, 0.2).when("terminal", &["growth"]),
        number("multiple_sd", "Uncertainty of the multiple", 0.0, 100.0).when("terminal", &["multiple"]),
        RUNS,
        SEED,
    ]
};

pub const TOOLS: &[Tool] = &[
    Tool {
        name: "wacc",
        label: "Cost of capital",
        group: "Intrinsic value",
        about: "What investors ask of the company a year: the return its shareholders and lenders want, each by its share of the money.",
        source: "Sharpe (1964) for the cost of equity; Hamada (1972) for the beta with and without debt",
        fields: &[
            amount("equity", "Market value of the shares"),
            amount("debt", "Debt"),
            amount("preferred", "Preferred stock"),
            rate("risk_free", "Risk-free rate", -0.05, 1.0).about("The yield of long government bonds."),
            rate("equity_premium", "Premium of shares over it", -0.1, 0.5).about("What investors expect of the whole share market above safe bonds, often 4% to 6%."),
            number("beta", "Beta", -10.0, 10.0).about("How strongly the share moves with the market: 1 is as much as the market itself."),
            choice("beta_is", "This beta", &[("levered", "Includes the debt"), ("unlevered", "Is without debt")]),
            table("peers", "Or take the middle beta of these companies", 0, 50, PEERS),
            rate("extra_premium", "Extra premium (size, country)", -0.2, 0.5),
            rate("cost_of_debt", "Interest rate on debt", 0.0, 1.0),
            rate("cost_of_preferred", "Dividend rate of the preferred", 0.0, 1.0),
            rate("tax", "Tax rate", 0.0, 0.9),
        ],
        outputs: || {
            vec![
                out::told("wacc", "Cost of capital", "rate", "What the company must earn a year on the money in it. Used to discount its cash flows."),
                out::one("cost_of_equity", "Return the shareholders want", "rate"),
                out::one("after_tax_cost_of_debt", "Cost of debt after tax", "rate"),
                out::told("levered_beta", "Beta with this debt", "number", "How strongly the share moves with the market: 1 is as much as the market itself."),
                out::told("unlevered_beta", "Beta without debt", "number", "The same for the business alone, before debt makes the share move more."),
                out::table("parts", "Where it comes from", &[("part", "Money", "text"), ("value", "Amount", "money"), ("weight", "Share", "rate"), ("cost", "Cost", "rate"), ("adds", "Adds", "rate")]),
                out::table("peers", "Betas of the companies given", &[("name", "Company", "text"), ("beta", "Beta", "number"), ("debt_to_equity", "Debt to market value", "number"), ("unlevered_beta", "Beta without debt", "number")]),
                out::steps(),
            ]
        },
        defaults: || json!(Wacc::default()),
        run: |v, n| wacc(parse(v)?, n),
    },
    Tool {
        name: "dcf",
        label: "Discounted cash flow",
        group: "Intrinsic value",
        about: "Forecasts the cash the business leaves each year, discounts it to today, and takes off the debt to reach a value per share.",
        source: "Free cash flow to the firm, as in Koller, Goedhart and Wessels, Valuation; mid-year convention as in Rosenbaum and Pearl, Investment Banking",
        fields: DCF,
        outputs: || {
            let mut all = forecast_outputs("");
            all.insert(1, out::told("upside", "Above the price today", "rate", "How far the value lies above today's share price."));
            all.push(out::grid("by_discount_rate", "Value of a share by discount rate (down) and what comes after the last year (across)", "money"));
            all.push(out::grid("by_growth_and_margin", "Value of a share with more growth (down) and more margin (across)", "money"));
            all
        },
        defaults: || with(json!(Forecast::default()), json!(Steps::default())),
        run: |v, n| dcf(parse(v.clone())?, parse(v)?, n),
    },
    Tool {
        name: "reverse_dcf",
        label: "Reverse discounted cash flow",
        group: "Intrinsic value",
        about: "Turns the forecast around: the yearly revenue growth that today's share price already takes for granted.",
        source: "Rappaport and Mauboussin, Expectations Investing",
        fields: REVERSE,
        outputs: || {
            let mut all = vec![
                out::told("implied_growth", "Growth the price takes for granted", "rate", "The yearly growth of revenue at which the forecast is worth just the share price."),
                out::one("price", "Share price", "money"),
                out::one("revenue_in_the_last_year", "Revenue this leads to in the last year", "money"),
                out::lines("by_growth", "Value of a share by yearly growth", ("growth", "rate"), &[("value_per_share", "Value of a share", "money")]),
            ];
            all.extend(forecast_outputs("forecast."));
            all
        },
        defaults: || json!(Forecast::default()),
        run: |v, n| reverse(parse(v)?, n),
    },
    Tool {
        name: "dcf_monte_carlo",
        label: "Discounted cash flow, simulated",
        group: "Intrinsic value",
        about: "Runs the forecast thousands of times with its assumptions moved at random, to show how wide the range of values is.",
        source: "Hertz (1964), Risk analysis in capital investment; normal and independent draws",
        fields: SIMULATED,
        outputs: || {
            let mut all = out::simulated("value_per_share", "Value of a share", "money");
            all.splice(0..0, [
                out::told("chance_above_price", "Chance that a share is worth more than its price", "rate", "The part of all runs that end above today's share price."),
                out::one("forecast_value_per_share", "Value of a share without the uncertainty", "money"),
            ]);
            all.push(out::one("chance_below_zero", "Chance that the debt is worth more than the business", "rate"));
            all.push(out::one("simulations", "Runs", "integer"));
            all.push(out::told("left_out", "Runs left out", "integer", "Runs whose later growth came too close to the discount rate to give a value."));
            all
        },
        defaults: || with(json!(Forecast::default()), json!(Doubts::default())),
        run: |v, n| simulate(parse(v.clone())?, parse(v)?, n),
    },
    Tool {
        name: "dividend_discount",
        label: "Dividend discount",
        group: "Intrinsic value",
        about: "Values a share by the dividends it will pay: at one steady growth, at two, and at a growth that fades from the first to the second.",
        source: "Gordon (1959); Fuller and Hsia (1984) for the H-model",
        fields: &[
            amount("dividend", "Dividend a share, last year"),
            rate("growth", "Growth at first", -0.99, 5.0),
            YEARS.called("Years of the first growth"),
            rate("long_growth", "Growth from then on", -0.5, 0.5),
            rate("required", "Return asked of the share", -0.5, 2.0),
            amount("price", "Share price today").optional(),
        ],
        outputs: || {
            vec![
                out::told("two_stage", "Value at two growth rates", "money", "Dividends grow fast for some years, then at the long growth for good."),
                out::told("h_model", "Value when growth fades", "money", "Growth falls in a straight line from the first to the long one."),
                out::told("gordon", "Value at the long growth only", "money", "One steady growth from today on."),
                out::told("return_at_this_price", "Return at today's price", "rate", "The yearly return a buyer earns if the dividends come as forecast."),
                out::told("upside", "Above the price today", "rate", "The value at two growth rates against today's share price."),
                out::table("years", "Dividends of the first years", &[("year", "Year", "integer"), ("dividend", "Dividend", "money"), ("discount_factor", "Discount factor", "number"), ("present_value", "Worth today", "money")]),
                out::one("price_at_the_end", "Share price at the end of them", "money"),
                out::one("present_value_of_that_price", "That price, worth today", "money"),
                out::steps(),
            ]
        },
        defaults: || json!(Dividends::default()),
        run: |v, n| dividends(parse(v)?, n),
    },
    Tool {
        name: "residual_income",
        label: "Residual income",
        group: "Intrinsic value",
        about: "Starts from book value and adds what the company earns over the return its shareholders ask for.",
        source: "Ohlson (1995), Earnings, book values, and dividends in equity valuation",
        fields: &[
            money("book_value", "Book value a share"),
            rates("roe", "Return on equity, by year (the last carries on)", -5.0, 5.0),
            rate("payout", "Share of profit paid out", 0.0, 2.0),
            rate("cost_of_equity", "Return asked of the share", 0.0, 2.0),
            YEARS,
            rate("persistence", "Excess profit kept each year afterwards", 0.0, 1.0).about("0: it is gone after the forecast. 1: it lasts for good."),
            amount("price", "Share price today").optional(),
        ],
        outputs: || {
            vec![
                out::one("value_per_share", "Value of a share", "money"),
                out::told("upside", "Above the price today", "rate", "How far the value lies above today's share price."),
                out::told("price_to_book", "Value to book value", "number", "Above 1 when the company earns more than its shareholders ask for."),
                out::table("bridge", "What it is made of", &[("item", "Part", "text"), ("value", "Worth today", "money")]),
                out::table("years", "Year by year", &[
                    ("year", "Year", "integer"), ("opening_book_value", "Book value at the start", "money"),
                    ("earnings", "Earnings", "money"),
                    ("charge_for_equity", "Return asked for", "money"), ("residual_income", "Earned above it", "money"),
                    ("dividend", "Dividend", "money"),
                    ("closing_book_value", "Book value at the end", "money"), ("present_value", "Worth today", "money"),
                ]),
                out::one("value_after_the_forecast", "Excess profit afterwards, at the end of the last year", "money"),
            ]
        },
        defaults: || json!(Residual::default()),
        run: |v, n| residual(parse(v)?, n),
    },
    Tool {
        name: "graham",
        label: "Graham's number and growth formula",
        group: "Intrinsic value",
        about: "Two quick rules of Benjamin Graham: the most a careful investor pays for these earnings and assets, and a value for a given growth.",
        source: "Graham, The Intelligent Investor (15 times earnings by 1.5 times book, and 8.5 plus twice the growth)",
        fields: &[
            money("eps", "Earnings a share"),
            money("book_value", "Book value a share"),
            rate("growth", "Growth of earnings, 7 to 10 years", -0.5, 1.0),
            rate("bond_yield", "Yield of the best company bonds", 0.0001, 1.0),
            money("current_assets", "Current assets a share"),
            amount("liabilities", "All liabilities a share"),
            amount("price", "Share price today").optional(),
        ],
        outputs: || {
            vec![
                out::told("graham_number", "Graham's number", "money", "The most a careful investor pays for these earnings and this book value."),
                out::told("growth_value", "Value for the growth", "money", "Graham's formula for a growing company, at today's bond yield."),
                out::told("net_current_assets", "Current assets left after all liabilities, a share", "money", "Graham looked for shares at two thirds of this or less."),
                out::one("below_graham_number", "The price is below Graham's number", "boolean"),
                out::one("price_to_earnings", "Price to earnings", "number"),
                out::one("price_to_book", "Price to book value", "number"),
                out::steps(),
            ]
        },
        defaults: || json!(Graham::default()),
        run: |v, n| graham(parse(v)?, n),
    },
];

/// What `Forecast::explain` gives, under `at`.
fn forecast_outputs(at: &str) -> Vec<Value> {
    let k = |s: &str| format!("{at}{s}");
    vec![
        out::one(&k("value_per_share"), "Value of a share", "money"),
        out::told(
            &k("enterprise_value"),
            "Value of the business",
            "money",
            "All of its future cash, worth today, before the debt.",
        ),
        out::told(
            &k("equity_value"),
            "Value of the shares",
            "money",
            "What is left of it after the debt, with the cash.",
        ),
        out::told(
            &k("terminal.share_of_enterprise_value"),
            "Part that lies after the forecast",
            "rate",
            "The larger it is, the more rests on the assumptions for the far future.",
        ),
        out::told(
            &k("terminal.ebitda_multiple"),
            "Multiple of EBITDA at the end",
            "number",
            "What the value after the forecast is in years of EBITDA: profit before interest, tax and depreciation.",
        ),
        out::told(
            &k("terminal.growth"),
            "Growth after the last year",
            "rate",
            "The growth for good that the value after the forecast takes for granted.",
        ),
        out::one(&k("terminal.value"), "Value after the forecast, at its end", "money"),
        out::one(&k("terminal.present_value"), "The same, worth today", "money"),
        out::table(
            &k("bridge"),
            "From the business to the shares",
            &[("item", "Part", "text"), ("value", "Worth today", "money")],
        ),
        out::table(
            &k("years"),
            "Year by year",
            &[
                ("year", "Year", "integer"),
                ("growth", "Growth", "rate"),
                ("revenue", "Revenue", "money"),
                ("margin", "Margin", "rate"),
                ("ebit", "Operating profit", "money"),
                ("tax", "Tax", "money"),
                ("depreciation", "Depreciation", "money"),
                ("capital_spending", "Capital spending", "money"),
                ("added_working_capital", "Added working capital", "money"),
                ("free_cash_flow", "Cash left", "money"),
                ("discount_factor", "Discount factor", "number"),
                ("present_value", "Worth today", "money"),
            ],
        ),
        out::lines(
            &k("years"),
            "Cash left each year",
            ("year", "integer"),
            &[("free_cash_flow", "Cash left", "money"), ("present_value", "Worth today", "money")],
        ),
    ]
}

/// Two sets of inputs in one.
fn with(mut a: Value, b: Value) -> Value {
    if let (Value::Object(a), Value::Object(b)) = (&mut a, b) {
        a.extend(b);
    }
    a
}

pub fn upside(value: f64, price: Option<f64>) -> Option<f64> {
    price.filter(|p| *p > 0.0).map(|p| value / p - 1.0).filter(|u| u.is_finite())
}

// ---- cost of capital -------------------------------------------------------

#[derive(Serialize, Deserialize, Clone)]
struct Peer {
    name: String,
    beta: f64,
    debt: f64,
    equity: f64,
    tax: f64,
}

#[derive(Serialize, Deserialize, Clone)]
struct Wacc {
    equity: f64,
    debt: f64,
    preferred: f64,
    risk_free: f64,
    equity_premium: f64,
    beta: f64,
    beta_is: String,
    peers: Vec<Peer>,
    extra_premium: f64,
    cost_of_debt: f64,
    cost_of_preferred: f64,
    tax: f64,
}

impl Default for Wacc {
    fn default() -> Self {
        Self {
            equity: 700.0,
            debt: 300.0,
            preferred: 0.0,
            risk_free: 0.04,
            equity_premium: 0.05,
            beta: 1.2,
            beta_is: "levered".into(),
            peers: vec![],
            extra_premium: 0.0,
            cost_of_debt: 0.06,
            cost_of_preferred: 0.07,
            tax: 0.25,
        }
    }
}

/// Hamada: what debt adds to the beta of the business itself.
fn gearing(debt: f64, equity: f64, tax: f64) -> f64 {
    1.0 + (1.0 - tax) * debt / equity
}

fn wacc(i: Wacc, notes: &mut Notes) -> Answer {
    let total = i.equity + i.debt + i.preferred;
    notes.when(total == 0.0, "There is no equity, debt or preferred stock to weigh.");
    notes.when(i.equity == 0.0, "Without a market value of the shares the beta cannot carry the debt.");
    let own = gearing(i.debt, i.equity, i.tax);
    let peers: Vec<(f64, Value)> = i
        .peers
        .iter()
        .map(|p| {
            let bare = if p.equity > 0.0 { p.beta / gearing(p.debt, p.equity, p.tax) } else { f64::NAN };
            (bare, json!({"name": p.name, "beta": p.beta, "debt_to_equity": if p.equity > 0.0 { p.debt / p.equity } else { f64::NAN }, "unlevered_beta": bare}))
        })
        .collect();
    notes.when(peers.iter().any(|p| !p.0.is_finite()), "Companies without a market value are left out of the betas.");
    let bare: Vec<f64> = peers.iter().map(|p| p.0).filter(|b| b.is_finite()).collect();
    let (unlevered, from) = match (bare.is_empty(), i.beta_is.as_str()) {
        (false, _) => (math::quantile(&bare, 0.5), "middle of the companies' betas without debt"),
        (true, "unlevered") => (i.beta, "as given"),
        _ => (i.beta / own, "beta / (1 + (1 − tax) × debt / equity)"),
    };
    let levered = unlevered * own;
    let equity_cost = i.risk_free + levered * i.equity_premium + i.extra_premium;
    let debt_cost = i.cost_of_debt * (1.0 - i.tax);
    let (we, wd, wp) = (i.equity / total, i.debt / total, i.preferred / total);
    let rate = we * equity_cost + wd * debt_cost + wp * i.cost_of_preferred;
    Ok(json!({
        "wacc": rate,
        "cost_of_equity": equity_cost,
        "after_tax_cost_of_debt": debt_cost,
        "unlevered_beta": unlevered,
        "levered_beta": levered,
        "peers": peers.into_iter().map(|p| p.1).collect::<Vec<_>>(),
        "parts": [
            {"part": "Shares", "value": i.equity, "weight": we, "cost": equity_cost, "adds": we * equity_cost},
            {"part": "Debt", "value": i.debt, "weight": wd, "cost": debt_cost, "adds": wd * debt_cost},
            {"part": "Preferred", "value": i.preferred, "weight": wp, "cost": i.cost_of_preferred, "adds": wp * i.cost_of_preferred},
        ],
        "steps": [
            step("Beta without debt", from, unlevered),
            step("Beta with this company's debt", "beta without debt × (1 + (1 − tax) × debt / equity)", levered),
            step("Cost of equity", "risk-free + beta × premium + extra premium", equity_cost),
            step("Cost of debt after tax", "interest rate × (1 − tax)", debt_cost),
            step("Cost of capital", "each cost by its share of the money", rate),
        ],
    }))
}

// ---- the forecast ----------------------------------------------------------

#[derive(Serialize, Deserialize, Clone)]
pub struct Forecast {
    revenue: f64,
    years: usize,
    growth: Vec<f64>,
    margin: Vec<f64>,
    tax: f64,
    depreciation: f64,
    capex: f64,
    working_capital: f64,
    wacc: f64,
    terminal: String,
    terminal_growth: f64,
    exit_multiple: f64,
    mid_year: bool,
    debt: f64,
    cash: f64,
    preferred: f64,
    minorities: f64,
    shares: f64,
    price: Option<f64>,
}

impl Default for Forecast {
    fn default() -> Self {
        Self {
            revenue: 1_000.0,
            years: 5,
            growth: vec![0.10, 0.09, 0.08, 0.06, 0.04],
            margin: vec![0.18, 0.19, 0.20],
            tax: 0.25,
            depreciation: 0.04,
            capex: 0.05,
            working_capital: 0.10,
            wacc: 0.09,
            terminal: "growth".into(),
            terminal_growth: 0.025,
            exit_multiple: 10.0,
            mid_year: false,
            debt: 400.0,
            cash: 150.0,
            preferred: 0.0,
            minorities: 0.0,
            shares: 100.0,
            price: Some(20.0),
        }
    }
}

#[derive(Serialize, Clone, Copy)]
struct Year {
    year: usize,
    growth: f64,
    revenue: f64,
    margin: f64,
    ebit: f64,
    tax: f64,
    depreciation: f64,
    capital_spending: f64,
    added_working_capital: f64,
    free_cash_flow: f64,
    discount_factor: f64,
    present_value: f64,
}

struct Worth {
    years: Vec<Year>,
    /// The year after the last one, on which the steady growth stands.
    next: Year,
    terminal: f64,
    terminal_present: f64,
    enterprise: f64,
    equity: f64,
    per_share: f64,
}

impl Forecast {
    /// A loss pays no tax, and earns no credit for later years.
    fn year(&self, year: usize, before: f64, growth: f64, margin: f64) -> Year {
        let revenue = before * (1.0 + growth);
        let ebit = revenue * margin;
        let tax = (ebit * self.tax).max(0.0);
        let (depreciation, spent) = (revenue * self.depreciation, revenue * self.capex);
        let added = (revenue - before) * self.working_capital;
        let free = ebit - tax + depreciation - spent - added;
        let when = year as f64 - if self.mid_year { 0.5 } else { 0.0 };
        let factor = (1.0 + self.wacc).powf(-when);
        Year {
            year,
            growth,
            revenue,
            margin,
            ebit,
            tax,
            depreciation,
            capital_spending: spent,
            added_working_capital: added,
            free_cash_flow: free,
            discount_factor: factor,
            present_value: free * factor,
        }
    }

    fn by_multiple(&self) -> bool {
        self.terminal == "multiple"
    }

    /// Not a number when the terminal growth is not below the discount rate.
    fn worth(&self) -> Worth {
        let mut years: Vec<Year> = Vec::with_capacity(self.years);
        let mut revenue = self.revenue;
        for t in 0..self.years {
            years.push(self.year(t + 1, revenue, at(&self.growth, t), at(&self.margin, t)));
            revenue = years[t].revenue;
        }
        let last = years[self.years - 1];
        let next = self.year(self.years + 1, last.revenue, self.terminal_growth, last.margin);
        let whole = (1.0 + self.wacc).powf(-(self.years as f64));
        let (terminal, factor) = if self.by_multiple() {
            // A sale takes place at the end of the year, whenever the cash came.
            ((last.ebit + last.depreciation) * self.exit_multiple, whole)
        } else if self.wacc > self.terminal_growth {
            // A year's cash before the first of these flows: so, with cash in
            // the middle of the year, half a year before the end.
            (next.free_cash_flow / (self.wacc - self.terminal_growth), last.discount_factor)
        } else {
            (f64::NAN, whole)
        };
        let terminal_present = terminal * factor;
        let enterprise = years.iter().map(|y| y.present_value).sum::<f64>() + terminal_present;
        let equity = enterprise - self.debt + self.cash - self.preferred - self.minorities;
        Worth { years, next, terminal, terminal_present, enterprise, equity, per_share: equity / self.shares }
    }

    /// What the terminal value takes for granted in the terms of the other
    /// method: (growth, multiple).
    fn implied(&self, w: &Worth) -> (f64, f64) {
        let last = w.years[self.years - 1];
        let half = if self.mid_year { (1.0 + self.wacc).sqrt() } else { 1.0 };
        if !self.by_multiple() {
            return (self.terminal_growth, w.terminal * half / (last.ebit + last.depreciation));
        }
        // The flow of the next year is a + b·g, a straight line in the growth
        // while the profit keeps its sign, so g = (T·wacc − a) / (T + b).
        let flow = |g| self.year(self.years + 1, last.revenue, g, last.margin).free_cash_flow;
        let (a, t) = (flow(0.0), w.terminal / half);
        ((t * self.wacc - a) / (t + flow(1.0) - a), self.exit_multiple)
    }

    fn explain(&self, w: &Worth, notes: &mut Notes) -> Value {
        let steady = !self.by_multiple();
        notes.when(
            steady && w.terminal.is_nan(),
            "The growth after the last year is not below the discount rate, so the cash flows have no finite value.",
        );
        notes.when(self.shares == 0.0, "Without shares there is no value per share.");
        notes.remark(w.terminal < 0.0, "The last year's cash flow or EBITDA is negative, so the value after it is negative too: the forecast ends before the business pays its way.");
        notes.when(
            w.enterprise == 0.0,
            "The business is worth nothing, so no part of its value can lie after the forecast.",
        );
        notes.remark(w.equity < 0.0, "The debt is more than the business is worth, so nothing is left for the shares.");
        let (growth, multiple) = self.implied(w);
        notes.when(
            w.terminal.is_finite() && !(growth.is_finite() && multiple.is_finite()),
            "The last year has no profit to compare the terminal value with.",
        );
        json!({
            "value_per_share": w.per_share,
            "enterprise_value": w.enterprise,
            "equity_value": w.equity,
            "years": w.years,
            "terminal": {
                "method": self.terminal,
                "next_year": w.next,
                "value": w.terminal,
                "present_value": w.terminal_present,
                "share_of_enterprise_value": w.terminal_present / w.enterprise,
                "growth": growth,
                "ebitda_multiple": multiple,
            },
            "bridge": [
                {"item": "Cash flows of the forecast", "value": w.years.iter().map(|y| y.present_value).sum::<f64>()},
                {"item": "Value after the forecast", "value": w.terminal_present},
                {"item": "Debt", "value": -self.debt},
                {"item": "Cash", "value": self.cash},
                {"item": "Preferred stock", "value": -self.preferred},
                {"item": "Minority interests", "value": -self.minorities},
                {"item": "Value of the shares", "value": w.equity},
            ],
        })
    }
}

#[derive(Serialize, Deserialize)]
struct Steps {
    wacc_step: f64,
    terminal_growth_step: f64,
    multiple_step: f64,
    growth_step: f64,
    margin_step: f64,
}

impl Default for Steps {
    fn default() -> Self {
        Self { wacc_step: 0.01, terminal_growth_step: 0.005, multiple_step: 1.0, growth_step: 0.01, margin_step: 0.01 }
    }
}

fn dcf(i: Forecast, by: Steps, notes: &mut Notes) -> Answer {
    let w = i.worth();
    let mut out = i.explain(&w, notes);
    if let Some(u) = upside(w.per_share, i.price) {
        out["upside"] = json!(u);
    }
    let value = |f: Forecast| Some(f.worth().per_share).filter(|v| v.is_finite());
    let (name, middle, step): (fn(f64) -> String, f64, f64) = if i.by_multiple() {
        (times, i.exit_multiple, by.multiple_step)
    } else {
        (percent, i.terminal_growth, by.terminal_growth_step)
    };
    let ends: Vec<f64> = around(middle, step, 2).into_iter().filter(|x| !i.by_multiple() || *x >= 0.0).collect();
    let rates: Vec<f64> = around(i.wacc, by.wacc_step, 2).into_iter().filter(|r| *r > -0.9).collect();
    let first = grid((percent, name), &rates, &ends, |wacc, end| {
        let f = Forecast { wacc, ..i.clone() };
        value(if f.by_multiple() {
            Forecast { exit_multiple: end, ..f }
        } else {
            Forecast { terminal_growth: end, ..f }
        })
    });
    let shifted = |x: &[f64], by: f64, low: f64| x.iter().map(|v| (v + by).max(low)).collect::<Vec<_>>();
    let second = grid((percent, percent), &around(0.0, by.growth_step, 2), &around(0.0, by.margin_step, 2), |g, m| {
        value(Forecast { growth: shifted(&i.growth, g, -1.0), margin: shifted(&i.margin, m, -20.0), ..i.clone() })
    });
    let gaps = |t: &Value| {
        t["values"].as_array().is_some_and(|r| r.iter().flat_map(|r| r.as_array()).flatten().any(Value::is_null))
    };
    notes.when(
        w.per_share.is_finite() && (gaps(&first) || gaps(&second)),
        "Table entries are empty where the later growth is not below the discount rate.",
    );
    out["by_discount_rate"] = first;
    out["by_growth_and_margin"] = second;
    Ok(out)
}

fn reverse(i: Forecast, notes: &mut Notes) -> Answer {
    let price = i.price.unwrap_or(0.0);
    let grown = |g: f64| Forecast { growth: vec![g], ..i.clone() };
    let gap = |g: f64| grown(g).worth().per_share - price;
    // Every half point from −90% to 500% a year.
    let mut found = crossings(gap, (-180..=1000).map(|k| f64::from(k) * 0.005));
    // Where sums run so high that their digits cancel out, a sign may turn
    // without the value ever being the price.
    found.retain(|g| gap(*g).abs() <= 1e-6 * price);
    let steady = !i.by_multiple() && i.wacc <= i.terminal_growth;
    let table: Vec<Value> = (-4..=10)
        .map(|k| f64::from(k) * 0.05)
        .map(|g| json!({"growth": g, "value_per_share": grown(g).worth().per_share}))
        .collect();
    let mut out = json!({
        "price": price,
        "implied_growth": null,
        "all_growth_rates": found,
        "by_growth": table,
    });
    match found[..] {
        [g] => {
            let f = grown(g);
            let w = f.worth();
            out["implied_growth"] = json!(g);
            out["revenue_in_the_last_year"] = json!(w.years[i.years - 1].revenue);
            out["forecast"] = f.explain(&w, notes);
        }
        [] if steady => notes.add(
            "The growth after the last year is not below the discount rate, so the cash flows have no finite value.",
        ),
        [] if i.shares == 0.0 => notes.add("Without shares there is no value per share."),
        [] => notes
            .add("No growth between −90% and 500% a year gives this price with these margins and this discount rate."),
        _ => notes.add(
            "More than one growth rate gives this price: growth costs so much here that value rises and falls with it.",
        ),
    }
    Ok(out)
}

#[derive(Serialize, Deserialize)]
struct Doubts {
    growth_sd: f64,
    margin_sd: f64,
    wacc_sd: f64,
    terminal_growth_sd: f64,
    multiple_sd: f64,
    simulations: usize,
    seed: u64,
}

impl Default for Doubts {
    fn default() -> Self {
        Self {
            growth_sd: 0.02,
            margin_sd: 0.02,
            wacc_sd: 0.01,
            terminal_growth_sd: 0.005,
            multiple_sd: 1.5,
            simulations: 10_000,
            seed: 1,
        }
    }
}

/// Closer than this to the discount rate, the later growth makes a value so
/// large that a handful of draws would decide the average.
const ROOM: f64 = 0.01;

fn simulate(i: Forecast, d: Doubts, notes: &mut Notes) -> Answer {
    let mut rng = Rng::new(d.seed);
    let mut f = i.clone();
    let mut values = Vec::with_capacity(d.simulations);
    for _ in 0..d.simulations {
        // One draw for the whole forecast: a company does better or worse than
        // thought for years, and not by a new coin each year. All five are
        // drawn whatever the method, so that the seed means the same for both.
        let [g, m, w, t, x] =
            [d.growth_sd, d.margin_sd, d.wacc_sd, d.terminal_growth_sd, d.multiple_sd].map(|sd| sd * rng.normal());
        f.growth.iter_mut().zip(&i.growth).for_each(|(a, b)| *a = (b + g).max(-1.0));
        f.margin.iter_mut().zip(&i.margin).for_each(|(a, b)| *a = (b + m).min(1.0));
        f.wacc = i.wacc + w;
        f.terminal_growth = i.terminal_growth + t;
        f.exit_multiple = (i.exit_multiple + x).max(0.0);
        if f.wacc <= -0.9 || (!f.by_multiple() && f.wacc - f.terminal_growth < ROOM) {
            continue;
        }
        let v = f.worth().per_share;
        if v.is_finite() {
            values.push(v);
        }
    }
    let base = i.worth();
    let left_out = d.simulations - values.len();
    notes.when(i.shares == 0.0, "Without shares there is no value per share.");
    notes.when(
        base.terminal.is_nan(),
        "The growth after the last year is not below the discount rate, so the forecast itself has no finite value.",
    );
    notes.remark(
        i.shares > 0.0 && left_out > 0,
        format!("{left_out} of {} runs were left out: their later growth came within one point of the discount rate, where value runs to infinity.", d.simulations),
    );
    notes.when(values.is_empty(), "No run gave a value.");
    let share = |f: &dyn Fn(f64) -> bool| values.iter().filter(|v| f(**v)).count() as f64 / values.len() as f64;
    let mut out = json!({
        "forecast_value_per_share": base.per_share,
        "value_per_share": simulated(&values),
        "simulations": d.simulations,
        "left_out": left_out,
        "chance_below_zero": share(&|v| v < 0.0),
    });
    if let Some(p) = i.price {
        out["chance_above_price"] = json!(share(&|v| v > p));
    }
    Ok(out)
}

// ---- dividends and book value ----------------------------------------------

#[derive(Serialize, Deserialize)]
struct Dividends {
    dividend: f64,
    growth: f64,
    years: usize,
    long_growth: f64,
    required: f64,
    price: Option<f64>,
}

impl Default for Dividends {
    fn default() -> Self {
        Self { dividend: 2.0, growth: 0.10, years: 5, long_growth: 0.03, required: 0.08, price: Some(60.0) }
    }
}

/// The value at two growth rates, the schedule and the price at its end.
fn two_stage(i: &Dividends, required: f64) -> (f64, Vec<Value>, f64) {
    let (mut dividend, mut sum, mut factor) = (i.dividend, 0.0, 1.0);
    let mut rows = Vec::with_capacity(i.years);
    for year in 1..=i.years {
        dividend *= 1.0 + i.growth;
        factor /= 1.0 + required;
        sum += dividend * factor;
        rows.push(
            json!({"year": year, "dividend": dividend, "discount_factor": factor, "present_value": dividend * factor}),
        );
    }
    let end = dividend * (1.0 + i.long_growth) / (required - i.long_growth);
    (sum + end * factor, rows, end)
}

fn dividends(i: Dividends, notes: &mut Notes) -> Answer {
    let gap = i.required - i.long_growth;
    if gap <= 0.0 {
        notes.add("The long growth is not below the return asked for, so the dividends have no finite value.");
        return Ok(json!({"gordon": null, "two_stage": null, "h_model": null}));
    }
    let gordon = i.dividend * (1.0 + i.long_growth) / gap;
    let (staged, rows, end) = two_stage(&i, i.required);
    // Growth fades in a straight line over the years given; H is half of them.
    let half = i.years as f64 / 2.0;
    let fading = i.dividend * ((1.0 + i.long_growth) + half * (i.growth - i.long_growth)) / gap;
    let mut out = json!({
        "gordon": gordon,
        "two_stage": staged,
        "h_model": fading,
        "years": rows,
        "price_at_the_end": end,
        "present_value_of_that_price": end * (1.0 + i.required).powi(-(i.years as i32)),
        "steps": [
            step("Steady growth", "dividend × (1 + long growth) / (return − long growth)", gordon),
            step("Two growth rates", "dividends of the first years, and the price at their end, discounted", staged),
            step("Fading growth", "dividend × (1 + long growth + half the years × (growth − long growth)) / (return − long growth)", fading),
        ],
    });
    if let Some(p) = i.price {
        let r = math::root(|r| two_stage(&i, r).0 - p, i.long_growth + 1e-9, 20.0);
        out["return_at_this_price"] =
            json!(notes.take(r.ok_or_else(|| "No return makes the dividends worth this price.".into())));
        if let Some(u) = upside(staged, i.price) {
            out["upside"] = json!(u);
        }
    }
    Ok(out)
}

#[derive(Serialize, Deserialize)]
struct Residual {
    book_value: f64,
    roe: Vec<f64>,
    payout: f64,
    cost_of_equity: f64,
    years: usize,
    persistence: f64,
    price: Option<f64>,
}

impl Default for Residual {
    fn default() -> Self {
        Self {
            book_value: 20.0,
            roe: vec![0.18, 0.17, 0.16, 0.15, 0.14],
            payout: 0.4,
            cost_of_equity: 0.09,
            years: 5,
            persistence: 0.6,
            price: Some(25.0),
        }
    }
}

fn residual(i: Residual, notes: &mut Notes) -> Answer {
    let r = i.cost_of_equity;
    let (mut book, mut factor, mut sum, mut last) = (i.book_value, 1.0, 0.0, 0.0);
    let mut rows = Vec::with_capacity(i.years);
    for t in 0..i.years {
        let open = book;
        let earned = open * at(&i.roe, t);
        let charge = open * r;
        last = earned - charge;
        // Clean surplus: book value moves by profit less dividends alone.
        let paid = earned * i.payout;
        book = open + earned - paid;
        factor /= 1.0 + r;
        sum += last * factor;
        rows.push(json!({
            "year": t + 1, "opening_book_value": open, "earnings": earned, "charge_for_equity": charge,
            "residual_income": last,
            "dividend": paid, "closing_book_value": book, "discount_factor": factor, "present_value": last * factor,
        }));
    }
    let after = last * i.persistence / (1.0 + r - i.persistence);
    let value = i.book_value + sum + after * factor;
    notes.when(!value.is_finite(), "Excess profit that never fades, at a cost of equity of 0, has no finite value.");
    notes.when(i.book_value <= 0.0, "Book value is not above 0, so a return on it says little.");
    let mut out = json!({
        "value_per_share": value,
        "years": rows,
        "bridge": [
            {"item": "Book value", "value": i.book_value},
            {"item": "Excess profit of the forecast", "value": sum},
            {"item": "Excess profit afterwards", "value": after * factor},
        ],
        "value_after_the_forecast": after,
        "price_to_book": if i.book_value > 0.0 { value / i.book_value } else { f64::NAN },
    });
    if let Some(u) = upside(value, i.price) {
        out["upside"] = json!(u);
    }
    Ok(out)
}

#[derive(Serialize, Deserialize)]
struct Graham {
    eps: f64,
    book_value: f64,
    growth: f64,
    bond_yield: f64,
    current_assets: f64,
    liabilities: f64,
    price: Option<f64>,
}

impl Default for Graham {
    fn default() -> Self {
        Self {
            eps: 4.0,
            book_value: 30.0,
            growth: 0.05,
            bond_yield: 0.05,
            current_assets: 25.0,
            liabilities: 18.0,
            price: Some(45.0),
        }
    }
}

fn graham(i: Graham, notes: &mut Notes) -> Answer {
    let good = i.eps > 0.0 && i.book_value > 0.0;
    notes.when(!good, "The number needs earnings and a book value above 0.");
    let number = if good { (22.5 * i.eps * i.book_value).sqrt() } else { f64::NAN };
    // Growth and yield go in as percentages; 4.4% was the yield of 1962.
    let plain = i.eps * (8.5 + 200.0 * i.growth);
    let today = plain * 0.044 / i.bond_yield;
    let mut out = json!({
        "graham_number": number,
        "growth_value": today,
        "net_current_assets": i.current_assets - i.liabilities,
        "steps": [
            step("Graham number", "√(22.5 × earnings × book value)", number),
            step("Value for the growth", "earnings × (8.5 + 2 × growth in percent)", plain),
            step("At today's bond yield", "that × 4.4% / yield of the best bonds", today),
            step("Net current assets", "current assets − all liabilities", i.current_assets - i.liabilities),
        ],
    });
    if let Some(p) = i.price {
        out["price_to_earnings"] = json!(if i.eps > 0.0 { p / i.eps } else { f64::NAN });
        out["price_to_book"] = json!(if i.book_value > 0.0 { p / i.book_value } else { f64::NAN });
        out["below_graham_number"] = json!(p < number);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::super::run;
    use super::super::tests::{close, get, near};
    use super::*;

    #[test]
    fn cost_of_capital_by_hand() {
        // 700 of shares and 300 of debt, tax 25%: D/E = 3/7.
        // Beta without debt 1.2 / (1 + 0.75·3/7) = 1.2 / 1.3214286 = 0.9081081.
        // Equity 4% + 1.2·5% = 10%; debt 6%·0.75 = 4.5%; 0.7·10% + 0.3·4.5% = 8.35%.
        let v = run("wacc", json!({})).unwrap();
        close(&v, "wacc", 0.0835, 1e-12);
        close(&v, "unlevered_beta", 1.2 / (1.0 + 0.75 * 3.0 / 7.0), 1e-12);
        // Two peers without debt average to 1.0, carried back up to this debt.
        let p = |b: f64| json!({"name": "a", "beta": b, "debt": 0, "equity": 10, "tax": 0.3});
        let v = run("wacc", json!({"peers": [p(0.8), p(1.2)]})).unwrap();
        close(&v, "levered_beta", 1.0 + 0.75 * 3.0 / 7.0, 1e-12);
        // The beta given without debt comes back as such.
        let v = run("wacc", json!({"beta": 0.9, "beta_is": "unlevered"})).unwrap();
        close(&v, "unlevered_beta", 0.9, 1e-15);
        let v = run("wacc", json!({"equity": 0, "debt": 0})).unwrap();
        assert!(v["wacc"].is_null() && v["note"].is_string());
    }

    /// Round numbers: 100 of revenue, no growth, half of it profit, no tax.
    fn plain() -> Value {
        json!({
            "revenue": 100, "years": 2, "growth": [0.0], "margin": [0.5], "tax": 0, "depreciation": 0, "capex": 0,
            "working_capital": 0,
            "wacc": 0.1, "terminal_growth": 0.0, "debt": 100, "cash": 0, "shares": 10, "mid_year": false,
        })
    }

    fn changed(mut a: Value, b: Value) -> Value {
        a.as_object_mut().unwrap().extend(b.as_object().unwrap().clone());
        a
    }

    #[test]
    fn cash_flows_by_hand() {
        // 50 a year for ever at 10% is worth 500, whatever the length of the
        // forecast; less 100 of debt, over 10 shares, is 40 a share.
        for years in [1, 2, 7, 50] {
            let v = run("dcf", changed(plain(), json!({"years": years}))).unwrap();
            close(&v, "enterprise_value", 500.0, 1e-9);
            close(&v, "value_per_share", 40.0, 1e-10);
        }
        // Cash half a year earlier is worth √1.1 more.
        let v = run("dcf", changed(plain(), json!({"mid_year": true}))).unwrap();
        close(&v, "enterprise_value", 500.0 * 1.1_f64.sqrt(), 1e-9);
        // Growth for ever at 3% with all of it in the forecast: 50·1.03/(0.10 − 0.03).
        let v = run("dcf", changed(plain(), json!({"growth": [0.03], "terminal_growth": 0.03}))).unwrap();
        close(&v, "enterprise_value", 51.5 / 0.07, 1e-9);
        // One year in full. Revenue 1000·1.1 = 1100; EBIT 18% = 198; tax 49.5;
        // depreciation 44; capex 55; working capital 10% of 100 = 10:
        // 198 − 49.5 + 44 − 55 − 10 = 127.5.
        let v = run("dcf", json!({})).unwrap();
        close(&v["years"][0], "free_cash_flow", 127.5, 1e-9);
        close(&v["years"][0], "present_value", 127.5 / 1.09, 1e-9);
    }

    #[test]
    fn the_bridge_adds_up_and_the_tables_hold_the_value() {
        for (terminal, mid) in [("growth", false), ("growth", true), ("multiple", false), ("multiple", true)] {
            let input = json!({"terminal": terminal, "mid_year": mid, "preferred": 20, "minorities": 5, "price": 15});
            let v = run("dcf", input).unwrap();
            let b: Vec<f64> = v["bridge"].as_array().unwrap().iter().map(|r| get(r, "value")).collect();
            near(b[..6].iter().sum(), b[6], 1e-9);
            near(get(&v, "equity_value") / 100.0, get(&v, "value_per_share"), 1e-12);
            // The middle of each table is the forecast itself.
            for t in ["by_discount_rate", "by_growth_and_margin"] {
                near(v[t]["values"][2][2].as_f64().unwrap(), get(&v, "value_per_share"), 1e-9);
            }
            // The other method, fed what this one takes for granted, agrees.
            let other = if terminal == "growth" {
                json!({"terminal": "multiple", "exit_multiple": v["terminal"]["ebitda_multiple"], "mid_year": mid, "preferred": 20, "minorities": 5})
            } else {
                json!({"terminal": "growth", "terminal_growth": v["terminal"]["growth"], "mid_year": mid, "preferred": 20, "minorities": 5})
            };
            near(get(&run("dcf", other).unwrap(), "value_per_share"), get(&v, "value_per_share"), 1e-9);
        }
    }

    #[test]
    fn a_growth_not_below_the_discount_rate_has_no_value() {
        let v = run("dcf", json!({"wacc": 0.02, "terminal_growth": 0.02})).unwrap();
        assert!(v["value_per_share"].is_null() && v["note"].as_str().unwrap().contains("not below the discount rate"));
        let v = run("dcf", json!({"shares": 0})).unwrap();
        assert!(v["value_per_share"].is_null() && v["enterprise_value"].is_number());
        let v = run("dividend_discount", json!({"long_growth": 0.09})).unwrap();
        assert!(v["gordon"].is_null() && v["note"].is_string());
    }

    #[test]
    fn the_growth_that_went_in_comes_back() {
        for g in [-0.1, 0.0, 0.07, 0.25] {
            for terminal in ["growth", "multiple"] {
                let price = get(
                    &run("dcf", json!({"growth": [g], "years": 8, "terminal": terminal})).unwrap(),
                    "value_per_share",
                );
                let v = run("reverse_dcf", json!({"price": price, "years": 8, "terminal": terminal})).unwrap();
                close(&v, "implied_growth", g, 1e-9);
            }
        }
        let v = run("reverse_dcf", json!({"price": 1e12})).unwrap();
        assert!(v["implied_growth"].is_null() && v["note"].as_str().unwrap().contains("No growth"));
    }

    #[test]
    fn simulations_repeat_and_centre_on_the_forecast() {
        let sure = json!({"growth_sd": 0, "margin_sd": 0, "wacc_sd": 0, "terminal_growth_sd": 0, "simulations": 200});
        let v = run("dcf_monte_carlo", sure).unwrap();
        close(&v["value_per_share"], "p5", get(&v, "forecast_value_per_share"), 1e-9);
        close(&v["value_per_share"], "standard_deviation", 0.0, 1e-9);
        // Value is a straight line in the margin while it stays above 0, so an
        // uncertain margin alone leaves the average where the forecast is.
        let only = |seed: u64| json!({"growth_sd": 0, "wacc_sd": 0, "terminal_growth_sd": 0, "margin_sd": 0.02, "simulations": 5000, "seed": seed, "price": 10});
        let v = run("dcf_monte_carlo", only(3)).unwrap();
        let s = &v["value_per_share"];
        near(get(s, "mean"), get(&v, "forecast_value_per_share"), 4.0 * get(s, "standard_error"));
        assert_eq!(v, run("dcf_monte_carlo", only(3)).unwrap());
        assert_ne!(v, run("dcf_monte_carlo", only(4)).unwrap());
        assert!((0.0..=1.0).contains(&get(&v, "chance_above_price")));
    }

    #[test]
    fn dividends_by_hand() {
        // 2·1.03/0.05 = 41.2. With both growths at 3% all three agree.
        let v = run("dividend_discount", json!({"growth": 0.03})).unwrap();
        for k in ["gordon", "two_stage", "h_model"] {
            close(&v, k, 41.2, 1e-9);
        }
        // One year at 10%: 2.2/1.08 + 2.2·1.03/0.05/1.08 = 2.2/1.08·21.6 = 44.
        // Fading over that year: 2·(1.03 + 0.5·0.07)/0.05 = 42.6.
        let v = run("dividend_discount", json!({"years": 1, "price": 44})).unwrap();
        close(&v, "two_stage", 44.0, 1e-9);
        close(&v, "h_model", 42.6, 1e-9);
        // At its own value the share returns what was asked of it.
        close(&v, "return_at_this_price", 0.08, 1e-9);
    }

    #[test]
    fn residual_income_is_the_dividends_seen_otherwise() {
        // Ohlson: under clean surplus, book value and excess profit are worth
        // the dividends and the closing value (book value and what follows).
        let v = run("residual_income", json!({})).unwrap();
        let years = v["years"].as_array().unwrap();
        let paid: f64 = years.iter().map(|y| get(y, "dividend") * get(y, "discount_factor")).sum();
        let last = &years[4];
        let end = get(last, "closing_book_value") + get(&v, "value_after_the_forecast");
        near(paid + end * get(last, "discount_factor"), get(&v, "value_per_share"), 1e-10);
        // Earning just what is asked adds nothing to book value.
        let v = run("residual_income", json!({"roe": [0.09]})).unwrap();
        close(&v, "value_per_share", 20.0, 1e-12);
        // One year at 14% on 20, asked 9%: 1/1.09, and nothing afterwards.
        let v = run("residual_income", json!({"roe": [0.14], "years": 1, "persistence": 0})).unwrap();
        close(&v, "value_per_share", 20.0 + 1.0 / 1.09, 1e-12);
        let v = run("residual_income", json!({"cost_of_equity": 0, "persistence": 1})).unwrap();
        assert!(v["value_per_share"].is_null() && v["note"].is_string());
    }

    #[test]
    fn graham_by_hand() {
        // √(22.5·4·30) = √2700; 4·(8.5 + 10)·4.4/5 = 65.12.
        let v = run("graham", json!({})).unwrap();
        close(&v, "graham_number", 2700.0_f64.sqrt(), 1e-12);
        close(&v, "growth_value", 65.12, 1e-12);
        let v = run("graham", json!({"eps": -1})).unwrap();
        assert!(v["graham_number"].is_null() && v["note"].is_string());
    }
}
