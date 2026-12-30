//! Exchange rates, interest rates and growth of whole economies.

use super::super::math::cdf;
use super::tool::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const OUTPUTS: &[Field] =
    &[text("label", "Year"), price("output", "Output"), price("capital", "Capital"), price("labour", "Labour")];

pub const TOOLS: &[Tool] = &[
    Tool {
        name: "parity",
        label: "Interest-rate and purchasing-power parity",
        group: "Economics",
        about: "Works out the forward exchange rate that interest rates call for, the rate that prices call for, and whether a quoted forward leaves free money.",
        source: "Krugman, Obstfeld and Melitz, International Economics; rates are the price of one foreign unit in home money",
        fields: &[
            price("spot", "Exchange rate now (home money for one foreign unit)"),
            rate("home_rate", "Interest rate at home", -0.1, 2.0),
            rate("foreign_rate", "Interest rate abroad", -0.1, 2.0),
            number("years", "Years", 0.001, 50.0),
            choice("compounding", "Interest is", &[("simple", "Simple, as for less than a year"), ("yearly", "Compounded yearly"), ("continuous", "Compounded continuously")]),
            price("point", "Size of one point").about("0.0001 for most pairs, 0.01 for the yen."),
            price("forward", "Forward rate quoted").optional(),
            rate("home_inflation", "Inflation at home", -0.5, 10.0),
            rate("foreign_inflation", "Inflation abroad", -0.5, 10.0),
            price("home_price", "The same basket at home, in home money").optional(),
            price("foreign_price", "And abroad, in foreign money").optional(),
        ],
        outputs: || {
            vec![
                out::told("forward", "Fair forward rate", "number", "The rate at which lending at home and lending abroad come to the same."),
                out::told("forward_points", "In points above the rate now", "number", "How forward rates are quoted."),
                out::one("forward_premium_a_year", "The same a year, in percent", "rate"),
                out::one("quoted_forward.what_to_do", "At the forward quoted", "text"),
                out::told("quoted_forward.profit_for_each_unit", "Profit on each unit of home money", "number", "Before spreads and fees."),
                out::one("quoted_forward.away_from_parity", "Quoted forward above the fair one", "number"),
                out::one("quoted_forward.forward", "Quoted forward", "number"),
                out::one("quoted_forward.points", "In points", "number"),
                out::one("quoted_forward.lent_abroad_and_brought_back", "One unit lent abroad and brought back", "number"),
                out::one("quoted_forward.lent_at_home", "One unit lent at home", "number"),
                out::told("spot_expected_from_interest", "Rate later, by interest", "number", "Uncovered interest-rate parity: where the exchange rate goes if nobody is paid for its risk."),
                out::told("spot_expected_from_inflation", "Rate later, by inflation", "number", "Purchasing-power parity: where it goes if prices stay level between the two."),
                out::told("price_levels.home_money_above_its_worth_by", "Home money above its worth", "rate", "Above 0 the same basket costs more at home."),
                out::one("price_levels.rate_that_makes_prices_equal", "Rate that makes the baskets cost the same", "number"),
                out::one("price_levels.real_exchange_rate", "Real exchange rate", "number"),
                out::one("real_rate_at_home", "Interest over inflation at home", "rate"),
                out::one("real_rate_abroad", "Interest over inflation abroad", "rate"),
                out::steps(),
            ]
        },
        defaults: || json!(Parity::default()),
        run: |v, n| parity(parse(v)?, n),
    },
    Tool {
        name: "cross_rates",
        label: "Cross rates and triangular arbitrage",
        group: "Economics",
        about: "Builds the rate between two currencies through a third, and shows whether going round all three leaves a profit after the spreads.",
        source: "Sercu, International Finance (cross rates with bid and ask)",
        fields: &[
            text("first", "First currency"),
            text("second", "Second currency"),
            text("third", "Third currency"),
            price("first_second_bid", "First in second, bid"),
            price("first_second_ask", "First in second, ask"),
            price("second_third_bid", "Second in third, bid"),
            price("second_third_ask", "Second in third, ask"),
            price("first_third_bid", "First in third as quoted, bid"),
            price("first_third_ask", "First in third as quoted, ask"),
            amount("amount", "Money sent round, in the third"),
        ],
        outputs: || {
            vec![
                out::one("arbitrage", "Going round leaves a profit", "boolean"),
                out::one("best_profit", "Best profit, in the third currency", "money"),
                out::told("cross_bid", "First in third through the second, bid", "number", "What one unit of the first brings when sold through the second."),
                out::one("cross_ask", "The same, ask", "number"),
                out::one("quoted_bid", "First in third as quoted, bid", "number"),
                out::one("quoted_ask", "The same, ask", "number"),
                out::table("ways", "The two ways round", &[("way", "Way", "text"), ("one_becomes", "One becomes", "number"), ("gain", "Gain", "money")]),
                out::steps(),
            ]
        },
        defaults: || json!(Cross::default()),
        run: |v, n| cross(parse(v)?, n),
    },
    Tool {
        name: "taylor_rule",
        label: "Taylor rule",
        group: "Economics",
        about: "The interest rate a central bank would set by a simple rule, from how far inflation and output are from where they should be.",
        source: "Taylor (1993), Discretion versus policy rules in practice; smoothing as in Clarida, Gali and Gertler (2000)",
        fields: &[
            rate("inflation", "Inflation", -0.5, 10.0),
            rate("target", "Inflation aimed at", -0.1, 1.0),
            rate("output_gap", "Output above what is normal", -0.5, 0.5).about("The output gap: below 0 in a slump."),
            rate("neutral_real", "Neutral rate over inflation", -0.1, 0.2).about("The real rate that neither heats nor cools the economy. Taylor took 2%."),
            number("inflation_weight", "Weight of inflation", 0.0, 5.0),
            number("output_weight", "Weight of output", 0.0, 5.0),
            rate("smoothing", "Part of the last rate kept", 0.0, 1.0),
            rate("policy_rate", "Rate now", -0.1, 10.0),
            rate("floor", "Lowest rate possible", -0.1, 1.0),
        ],
        outputs: || {
            vec![
                out::one("rate", "Rate the rule asks for", "rate"),
                out::one("rule_above_rate_now", "Above the rate now", "rate"),
                out::one("rate_now", "Rate now", "rate"),
                out::one("rule_without_smoothing", "The rule without smoothing", "rate"),
                out::one("real_rate", "What is left after inflation", "rate"),
                out::grid("table", "Rate by inflation (down) and output above normal (across)", "rate"),
                out::table("steps", "How it is worked out", &[("what", "Step", "text"), ("how", "How", "text"), ("value", "Value", "rate")]),
            ]
        },
        defaults: || json!(Taylor::default()),
        run: |v, n| taylor(parse(v)?, n),
    },
    Tool {
        name: "growth_accounting",
        label: "Growth accounting",
        group: "Economics",
        about: "Splits an economy's growth into more capital, more labour, and what is left: getting more out of both.",
        source: "Solow (1957), Technical change and the aggregate production function; growth in logarithms, so that the parts add up exactly",
        fields: &[table("years", "Years, oldest first", 2, 50, OUTPUTS), rate("capital_share", "Part of income that goes to capital", 0.0, 1.0)],
        outputs: || {
            const PARTS: &[(&str, &str, &str)] = &[("from_capital", "From capital", "rate"), ("from_labour", "From labour", "rate"), ("from_productivity", "From getting more out of both", "rate")];
            vec![
                out::one("yearly_on_average.output", "Growth of output a year", "rate"),
                out::one("yearly_on_average.from_capital", "From more capital", "rate"),
                out::one("yearly_on_average.from_labour", "From more labour", "rate"),
                out::told("yearly_on_average.from_productivity", "From getting more out of both", "rate", "What capital and labour do not explain: total factor productivity."),
                out::one("yearly_on_average.output_for_each_worker", "Growth of output for each worker", "rate"),
                out::one("yearly_on_average.of_which_capital_for_each_worker", "Of which from more capital for each", "rate"),
                out::one("yearly_on_average.capital", "Growth of capital", "rate"),
                out::one("yearly_on_average.labour", "Growth of labour", "rate"),
                out::lines("growth", "Where growth came from", ("label", "text"), PARTS),
                out::table("growth", "Year by year", &[&[("label", "Year", "text"), ("output", "Output", "rate"), ("capital", "Capital", "rate"), ("labour", "Labour", "rate")], PARTS].concat()),
                out::lines("productivity", "Productivity, the first year at 100", ("label", "text"), &[("index", "Productivity", "number")]),
            ]
        },
        defaults: || json!(Accounts::default()),
        run: |v, n| accounts(parse(v)?, n),
    },
    Tool {
        name: "fisher",
        label: "Fisher equation",
        group: "Economics",
        about: "Ties together the interest rate, inflation and what is left after inflation: give two and it finds the third.",
        source: "Fisher (1930), The Theory of Interest",
        fields: &[
            choice("find", "Find", &[("real", "The real rate"), ("nominal", "The interest rate"), ("inflation", "Inflation")]),
            rate("nominal", "Interest rate", -0.5, 10.0),
            rate("real", "Real rate", -0.5, 10.0),
            rate("inflation", "Inflation", -0.5, 10.0),
            rate("tax", "Tax on interest", 0.0, 0.9),
        ],
        outputs: || {
            vec![
                out::told("value", "What was asked for", "rate", "The real rate, the interest rate or inflation, as chosen above."),
                out::told("rough_value", "By simply adding or taking off", "rate", "The short cut, good while all rates are small."),
                out::one("nominal", "Interest rate", "rate"),
                out::one("real", "Real rate", "rate"),
                out::one("inflation", "Inflation", "rate"),
                out::told("real_after_tax", "Real rate after tax", "rate", "Tax is on the whole interest, also on the part that only makes up for inflation."),
                out::table("steps", "How it is worked out", &[("what", "Step", "text"), ("how", "How", "text"), ("value", "Value", "rate")]),
            ]
        },
        defaults: || json!(Fisher::default()),
        run: |v, n| fisher(parse(v)?, n),
    },
    Tool {
        name: "equity_risk_premium",
        label: "Equity risk premium",
        group: "Economics",
        about: "What shares promise over safe bonds, seen from their dividends and growth and from their earnings.",
        source: "Gordon (1959) for dividends and growth; earnings yield as in Siegel, Stocks for the Long Run",
        fields: &[
            price("level", "Level of the index"),
            amount("payouts", "Dividends and buybacks, last year"),
            money("earnings", "Earnings, last year"),
            rate("growth", "Growth of payouts for good", -0.2, 0.3),
            rate("risk_free", "Yield of safe bonds", -0.05, 1.0),
            rate("inflation", "Inflation expected", -0.1, 1.0),
        ],
        outputs: || {
            vec![
                out::told("from_payouts_and_growth", "Premium by dividends and growth", "rate", "What shares promise a year above safe bonds, from what they pay out and how that grows."),
                out::told("from_earnings", "Premium by earnings", "rate", "Earnings over price, less the bond yield after inflation."),
                out::one("return_from_payouts_and_growth", "Return on shares by dividends and growth", "rate"),
                out::one("earnings_yield", "Earnings over price", "rate"),
                out::one("price_to_earnings", "Price to earnings", "number"),
                out::one("earnings_yield_less_bond_yield", "Earnings over price, less the bond yield", "rate"),
                out::one("real_bond_yield", "Bond yield after inflation", "rate"),
                out::table("steps", "How it is worked out", &[("what", "Step", "text"), ("how", "How", "text"), ("value", "Value", "rate")]),
            ]
        },
        defaults: || json!(Premium::default()),
        run: |v, n| premium(parse(v)?, n),
    },
    Tool {
        name: "debt_dynamics",
        label: "Government debt over time",
        group: "Economics",
        about: "Follows a government's debt against the size of its economy, and finds the budget balance that keeps it level or brings it to an aim.",
        source: "Blanchard, Macroeconomics: debt(t) = debt(t − 1) × (1 + interest) / (1 + growth) − primary balance",
        fields: &[
            rate("debt", "Debt now, of a year's GDP", 0.0, 10.0),
            rate("interest", "Interest paid on it", -0.1, 1.0).about("On average over all the debt there is."),
            rate("growth", "Growth of GDP", -0.5, 1.0).about("With the rise of prices in it, as the interest has."),
            rate("primary_balance", "Budget balance before interest, of GDP", -0.5, 0.5).about("Below 0 for a deficit."),
            YEARS,
            rate("target", "Debt wanted at the end, of GDP", 0.0, 10.0),
        ],
        outputs: || {
            vec![
                out::one("debt_at_the_end", "Debt at the end, of GDP", "rate"),
                out::told("balance_that_holds", "Balance that keeps the debt level", "rate", "Budget balance before interest, of GDP. Below 0 there can be a deficit and the debt still doesn't grow."),
                out::told("balance_for_the_aim", "Balance that reaches the aim", "rate", "The same every year until the end."),
                out::told("effort", "Change of budget that takes", "rate", "The balance that reaches the aim, less the one above, of GDP."),
                out::told("settles_at", "Where it settles in the long run", "rate", "Only when GDP grows faster than the interest."),
                out::lines("path", "Debt by year, of GDP", ("year", "integer"), &[("debt", "Debt", "rate"), ("with_the_aim", "With the balance that reaches the aim", "rate")]),
                out::table("path", "What moves it each year", &[("year", "Year", "integer"), ("debt", "Debt", "rate"), ("from_interest", "Interest", "rate"), ("from_growth", "Growth of GDP", "rate"), ("from_budget", "Budget", "rate")]),
                out::grid("table", "Debt at the end by interest (down) and growth (across)", "rate"),
            ]
        },
        defaults: || json!(Debt::default()),
        run: |v, n| debt(parse(v)?, n),
    },
    Tool {
        name: "carry_trade",
        label: "Carry trade",
        group: "Economics",
        about: "Borrows in a currency with low interest and lends in one with high interest: what that earns, and how far the exchange rate can fall before it loses.",
        source: "Burnside, Eichenbaum and Rebelo (2011), Carry trade and momentum in currency markets; the exchange rate is taken as lognormal",
        fields: &[
            rate("borrow_rate", "Interest paid on the borrowed currency", -0.1, 2.0),
            rate("lend_rate", "Interest earned on the other", -0.1, 2.0),
            rate("exchange_change", "Change you expect of the exchange rate a year", -0.9, 5.0).about("Of the currency you lend in, against the one you borrow. 0 when you have no view."),
            rate("volatility", "Yearly swings of the exchange rate", 0.0001, 5.0).about("One standard deviation: about 10% between large currencies."),
            number("years", "Years", 0.001, 50.0),
            number("leverage", "Position for each unit of own money", 0.01, 500.0),
        ],
        outputs: || {
            vec![
                out::told("expected", "Expected gain on own money", "rate", "With the change of the exchange rate you expect."),
                out::told("if_nothing_moves", "If the exchange rate stays", "rate", "The difference in interest alone, on own money."),
                out::told("break_even_fall", "Fall that takes all the gain", "rate", "Of the currency you lend in, over the whole time. Below 0 it has to rise for the trade to pay."),
                out::told("chance_of_loss", "Chance of a loss", "rate", "If the exchange rate moves as set above. Sudden falls are more common than this says."),
                out::told("carry_for_risk", "Interest gained for each unit of risk", "number", "Difference in interest a year by the yearly swings."),
                out::told("fall_that_takes_everything", "Fall that takes all own money", "rate", "Over the whole time. Empty when even a fall to 0 would not."),
                out::table("outcomes", "By what the exchange rate does", &[("change", "Change", "rate"), ("gain", "Gain on own money", "rate"), ("chance_of_worse", "Chance of this or worse", "rate")]),
                out::steps(),
            ]
        },
        defaults: || json!(Carry::default()),
        run: |v, n| carry(parse(v)?, n),
    },
];

// ---- exchange rates --------------------------------------------------------

#[derive(Serialize, Deserialize)]
struct Parity {
    spot: f64,
    home_rate: f64,
    foreign_rate: f64,
    years: f64,
    compounding: String,
    point: f64,
    forward: Option<f64>,
    home_inflation: f64,
    foreign_inflation: f64,
    home_price: Option<f64>,
    foreign_price: Option<f64>,
}

impl Default for Parity {
    fn default() -> Self {
        Self {
            spot: 1.10,
            home_rate: 0.05,
            foreign_rate: 0.03,
            years: 0.5,
            compounding: "simple".into(),
            point: 0.0001,
            forward: Some(1.115),
            home_inflation: 0.03,
            foreign_inflation: 0.02,
            home_price: Some(5.6),
            foreign_price: Some(4.8),
        }
    }
}

fn parity(i: Parity, notes: &mut Notes) -> Answer {
    let grown = |r: f64| match i.compounding.as_str() {
        "simple" => 1.0 + r * i.years,
        "yearly" => (1.0 + r).powf(i.years),
        _ => (r * i.years).exp(),
    };
    let (home, foreign) = (grown(i.home_rate), grown(i.foreign_rate));
    if home <= 0.0 || foreign <= 0.0 {
        return Err("Simple interest below 0 for so long leaves nothing: choose yearly compounding.".into());
    }
    let forward = i.spot * home / foreign;
    let prices = i.spot * ((1.0 + i.home_inflation) / (1.0 + i.foreign_inflation)).powf(i.years);
    let mut out = json!({
        "forward": forward,
        "forward_points": (forward - i.spot) / i.point,
        "forward_premium_a_year": (forward / i.spot - 1.0) / i.years,
        "spot_expected_from_interest": forward,
        "spot_expected_from_inflation": prices,
        "real_rate_at_home": (1.0 + i.home_rate) / (1.0 + i.home_inflation) - 1.0,
        "real_rate_abroad": (1.0 + i.foreign_rate) / (1.0 + i.foreign_inflation) - 1.0,
        "steps": [
            step("One unit of home money grows to", "by the interest rate at home", home),
            step("One foreign unit grows to", "by the interest rate abroad", foreign),
            step("Forward rate", "spot × the first / the second", forward),
            step("Forward points", "(forward − spot) / size of a point", (forward - i.spot) / i.point),
            step("Rate that keeps prices level", "spot × ((1 + inflation at home) / (1 + inflation abroad)) ^ years", prices),
        ],
    });
    if let Some(quoted) = i.forward {
        // One unit of home money lent abroad and brought back at the quoted rate.
        let round = foreign * quoted / i.spot;
        let gain = round - home;
        let free = gain.abs() > 1e-9;
        out["quoted_forward"] = json!({
            "forward": quoted, "points": (quoted - i.spot) / i.point, "away_from_parity": quoted - forward,
            "lent_abroad_and_brought_back": round, "lent_at_home": home, "profit_for_each_unit": gain.abs(),
            "what_to_do": if !free {
                "Nothing: the quoted rate is the fair one."
            } else if gain > 0.0 {
                "Borrow at home, lend abroad, and sell the foreign money forward."
            } else {
                "Borrow abroad, lend at home, and buy the foreign money forward."
            },
        });
        notes
            .remark(free, "The profit is before spreads, fees and the difference between borrowing and lending rates.");
    }
    if let (Some(a), Some(b)) = (i.home_price, i.foreign_price) {
        // Above 0: a basket costs more at home once changed into one money.
        out["price_levels"] = json!({"rate_that_makes_prices_equal": a / b, "home_money_above_its_worth_by": a / b / i.spot - 1.0, "real_exchange_rate": i.spot * b / a});
    }
    Ok(out)
}

#[derive(Serialize, Deserialize)]
struct Cross {
    first: String,
    second: String,
    third: String,
    first_second_bid: f64,
    first_second_ask: f64,
    second_third_bid: f64,
    second_third_ask: f64,
    first_third_bid: f64,
    first_third_ask: f64,
    amount: f64,
}

impl Default for Cross {
    fn default() -> Self {
        Self {
            first: "EUR".into(),
            second: "USD".into(),
            third: "JPY".into(),
            first_second_bid: 1.0998,
            first_second_ask: 1.1002,
            second_third_bid: 149.95,
            second_third_ask: 150.05,
            first_third_bid: 165.4,
            first_third_ask: 165.5,
            amount: 1_000_000.0,
        }
    }
}

fn cross(i: Cross, notes: &mut Notes) -> Answer {
    let pairs = [
        (i.first_second_bid, i.first_second_ask),
        (i.second_third_bid, i.second_third_ask),
        (i.first_third_bid, i.first_third_ask),
    ];
    if pairs.iter().any(|p| p.0 > p.1) {
        return Err("A bid is above its ask.".into());
    }
    let (a, b, c) = (&i.first, &i.second, &i.third);
    // Selling the first for the second and that for the third takes both bids.
    let (bid, ask) = (pairs[0].0 * pairs[1].0, pairs[0].1 * pairs[1].1);
    let (direct_bid, direct_ask) = pairs[2];
    let ways = [
        (format!("Buy {a} with {c}, sell it for {b}, and that for {c}"), bid / direct_ask),
        (format!("Buy {b} with {c}, buy {a} with it, and sell that for {c}"), direct_bid / ask),
    ];
    let best = ways.iter().map(|w| w.1).fold(0.0, f64::max);
    notes.remark(best > 1.0, "The profit is only there while all three prices hold at once, and before fees.");
    Ok(json!({
        "cross_bid": bid,
        "cross_ask": ask,
        "quoted_bid": direct_bid,
        "quoted_ask": direct_ask,
        "arbitrage": best > 1.0,
        "best_profit": (best - 1.0).max(0.0) * i.amount,
        "ways": ways.iter().map(|(what, x)| json!({"way": what, "one_becomes": x, "gain": (x - 1.0) * i.amount})).collect::<Vec<_>>(),
        "steps": [
            step("Cross bid", "bid of the first pair × bid of the second", bid),
            step("Cross ask", "ask of the first pair × ask of the second", ask),
        ],
    }))
}

// ---- interest and growth ---------------------------------------------------

#[derive(Serialize, Deserialize, Clone)]
struct Taylor {
    inflation: f64,
    target: f64,
    output_gap: f64,
    neutral_real: f64,
    inflation_weight: f64,
    output_weight: f64,
    smoothing: f64,
    policy_rate: f64,
    floor: f64,
}

impl Default for Taylor {
    fn default() -> Self {
        Self {
            inflation: 0.03,
            target: 0.02,
            output_gap: 0.01,
            neutral_real: 0.02,
            inflation_weight: 0.5,
            output_weight: 0.5,
            smoothing: 0.0,
            policy_rate: 0.045,
            floor: 0.0,
        }
    }
}

fn taylor(i: Taylor, notes: &mut Notes) -> Answer {
    let rule = |inflation: f64, gap: f64| {
        i.neutral_real + inflation + i.inflation_weight * (inflation - i.target) + i.output_weight * gap
    };
    let plain = rule(i.inflation, i.output_gap);
    let smooth = i.smoothing * i.policy_rate + (1.0 - i.smoothing) * plain;
    let rate = smooth.max(i.floor);
    notes.remark(smooth < i.floor, "The rule asks for less than the lowest rate possible.");
    let table = grid((percent, percent), &around(i.inflation, 0.01, 2), &around(i.output_gap, 0.01, 2), |p, g| {
        Some((i.smoothing * i.policy_rate + (1.0 - i.smoothing) * rule(p, g)).max(i.floor))
    });
    Ok(json!({
        "rate": rate,
        "rule_without_smoothing": plain,
        "rate_now": i.policy_rate,
        "rule_above_rate_now": rate - i.policy_rate,
        "real_rate": rate - i.inflation,
        "steps": [
            step("Neutral rate with inflation", "neutral real rate + inflation", i.neutral_real + i.inflation),
            step("For inflation", "weight × (inflation − aim)", i.inflation_weight * (i.inflation - i.target)),
            step("For output", "weight × output gap", i.output_weight * i.output_gap),
            step("The rule", "the three together", plain),
            step("Smoothed", "part kept × rate now + the rest × the rule", smooth),
            step("Rate", "not below the lowest possible", rate),
        ],
        "table": table,
    }))
}

#[derive(Serialize, Deserialize)]
struct Output {
    label: String,
    output: f64,
    capital: f64,
    labour: f64,
}

#[derive(Serialize, Deserialize)]
struct Accounts {
    years: Vec<Output>,
    capital_share: f64,
}

impl Default for Accounts {
    fn default() -> Self {
        let y = |label: &str, output, capital, labour| Output { label: label.into(), output, capital, labour };
        Self {
            years: vec![
                y("2021", 1_000.0, 3_000.0, 500.0),
                y("2022", 1_045.0, 3_120.0, 506.0),
                y("2023", 1_097.0, 3_260.0, 511.0),
                y("2024", 1_141.0, 3_400.0, 517.0),
            ],
            capital_share: 0.35,
        }
    }
}

fn accounts(i: Accounts, _: &mut Notes) -> Answer {
    let a = i.capital_share;
    let split = |from: &Output, to: &Output, years: f64| {
        let g = |x: f64, y: f64| (y / x).ln() / years;
        let (output, capital, labour) =
            (g(from.output, to.output), g(from.capital, to.capital), g(from.labour, to.labour));
        let left = output - a * capital - (1.0 - a) * labour;
        json!({
            "output": output, "capital": capital, "labour": labour, "from_capital": a * capital,
            "from_labour": (1.0 - a) * labour, "from_productivity": left,
            "output_for_each_worker": output - labour, "of_which_capital_for_each_worker": a * (capital - labour),
        })
    };
    let level = |y: &Output| y.output / (y.capital.powf(a) * y.labour.powf(1.0 - a));
    let base = level(&i.years[0]);
    let growth: Vec<Value> = i
        .years
        .windows(2)
        .map(|w| {
            let mut row = split(&w[0], &w[1], 1.0);
            row["label"] = json!(w[1].label);
            row
        })
        .collect();
    let last = i.years.len() - 1;
    Ok(json!({
        "yearly_on_average": split(&i.years[0], &i.years[last], last as f64),
        "growth": growth,
        "productivity": i.years.iter().map(|y| json!({"label": y.label, "index": 100.0 * level(y) / base})).collect::<Vec<_>>(),
    }))
}

#[derive(Serialize, Deserialize)]
struct Fisher {
    find: String,
    nominal: f64,
    real: f64,
    inflation: f64,
    tax: f64,
}

impl Default for Fisher {
    fn default() -> Self {
        Self { find: "real".into(), nominal: 0.06, real: 0.02, inflation: 0.03, tax: 0.2 }
    }
}

fn fisher(i: Fisher, _: &mut Notes) -> Answer {
    let (n, r, p) = (i.nominal, i.real, i.inflation);
    let (nominal, real, inflation, rough, how) = match i.find.as_str() {
        "nominal" => ((1.0 + r) * (1.0 + p) - 1.0, r, p, r + p, "(1 + real) × (1 + inflation) − 1"),
        "inflation" => (n, r, (1.0 + n) / (1.0 + r) - 1.0, n - r, "(1 + interest) / (1 + real) − 1"),
        _ => (n, (1.0 + n) / (1.0 + p) - 1.0, p, n - p, "(1 + interest) / (1 + inflation) − 1"),
    };
    let found = match i.find.as_str() {
        "nominal" => nominal,
        "inflation" => inflation,
        _ => real,
    };
    // Tax is on the whole interest, also on the part that only makes up for inflation.
    let kept = (1.0 + nominal * (1.0 - i.tax)) / (1.0 + inflation) - 1.0;
    Ok(json!({
        "value": found, "rough_value": rough, "nominal": nominal, "real": real, "inflation": inflation,
        "real_after_tax": kept,
        "steps": [
            step("Exactly", how, found),
            step("Roughly", "by adding or taking off", rough),
            step("Real rate after tax", "(1 + interest × (1 − tax)) / (1 + inflation) − 1", kept),
        ],
    }))
}

#[derive(Serialize, Deserialize)]
struct Premium {
    level: f64,
    payouts: f64,
    earnings: f64,
    growth: f64,
    risk_free: f64,
    inflation: f64,
}

impl Default for Premium {
    fn default() -> Self {
        Self { level: 5_000.0, payouts: 150.0, earnings: 230.0, growth: 0.05, risk_free: 0.042, inflation: 0.023 }
    }
}

fn premium(i: Premium, notes: &mut Notes) -> Answer {
    let next = i.payouts * (1.0 + i.growth) / i.level;
    let (gordon, earned) = (next + i.growth, i.earnings / i.level);
    let real = (1.0 + i.risk_free) / (1.0 + i.inflation) - 1.0;
    notes.when(i.earnings <= 0.0, "The index earns nothing, so its earnings yield promises nothing.");
    notes.remark(
        i.growth > i.risk_free + 0.02,
        "Growth for good well above the yield of safe bonds outgrows the economy: the first premium is then too high.",
    );
    Ok(json!({
        "from_payouts_and_growth": gordon - i.risk_free,
        "from_earnings": earned - real,
        "return_from_payouts_and_growth": gordon,
        "earnings_yield": earned,
        "price_to_earnings": if i.earnings > 0.0 { i.level / i.earnings } else { f64::NAN },
        "earnings_yield_less_bond_yield": earned - i.risk_free,
        "real_bond_yield": real,
        "steps": [
            step("Payouts next year, of the level", "payouts × (1 + growth) / level", next),
            step("Return on shares", "that + growth", gordon),
            step("Premium", "return − yield of safe bonds", gordon - i.risk_free),
            step("Earnings yield", "earnings / level", earned),
            step("Bond yield over inflation", "(1 + yield) / (1 + inflation) − 1", real),
            // Earnings rise with prices, so their yield is set against a real one.
            step("Premium by earnings", "earnings yield − real bond yield", earned - real),
        ],
    }))
}

#[derive(Serialize, Deserialize)]
struct Debt {
    debt: f64,
    interest: f64,
    growth: f64,
    primary_balance: f64,
    years: usize,
    target: f64,
}

impl Default for Debt {
    fn default() -> Self {
        Self { debt: 0.4, interest: 0.065, growth: 0.075, primary_balance: -0.005, years: 10, target: 0.35 }
    }
}

fn debt(i: Debt, notes: &mut Notes) -> Answer {
    // Debt of the year before weighs this much of the new year's GDP.
    let weight = |interest: f64, growth: f64| (1.0 + interest) / (1.0 + growth);
    let follow = |q: f64, balance: f64| -> Vec<f64> {
        let mut d = i.debt;
        std::iter::once(i.debt).chain((0..i.years).map(|_| { d = d * q - balance; d })).collect()
    };
    let q = weight(i.interest, i.growth);
    let holds = i.debt * (q - 1.0);
    // debt·qⁿ − balance·(1 + q + … + qⁿ⁻¹) is the aim.
    let sum: f64 = (0..i.years).map(|k| q.powi(k as i32)).sum();
    let needed = (i.debt * q.powi(i.years as i32) - i.target) / sum;
    let (now, aimed) = (follow(q, i.primary_balance), follow(q, needed));
    let path: Vec<Value> = (0..=i.years).map(|y| {
        let mut row = json!({ "year": y, "debt": now[y], "with_the_aim": aimed[y] });
        if y > 0 {
            row["from_interest"] = json!(now[y - 1] * i.interest / (1.0 + i.growth));
            row["from_growth"] = json!(-now[y - 1] * i.growth / (1.0 + i.growth));
            row["from_budget"] = json!(-i.primary_balance);
        }
        row
    }).collect();
    let settles = if q < 1.0 { -i.primary_balance / (1.0 - q) } else { f64::NAN };
    notes.when(q >= 1.0, "The interest is as high as the growth of GDP or higher, so the debt doesn't settle by itself: only a surplus before interest stops it.");
    notes.remark(settles < 0.0, "With this surplus the debt would be paid off in the end; below 0 the government has savings.");
    let end = |interest: f64, growth: f64| follow(weight(interest, growth), i.primary_balance).last().copied();
    Ok(json!({
        "debt_at_the_end": now[i.years],
        "balance_that_holds": holds,
        "balance_for_the_aim": needed,
        "effort": needed - i.primary_balance,
        "settles_at": settles,
        "path": path,
        "table": grid((percent, percent), &around(i.interest, 0.01, 2), &around(i.growth, 0.01, 2), end),
    }))
}

#[derive(Serialize, Deserialize)]
struct Carry {
    borrow_rate: f64,
    lend_rate: f64,
    exchange_change: f64,
    volatility: f64,
    years: f64,
    leverage: f64,
}

impl Default for Carry {
    fn default() -> Self {
        Self { borrow_rate: 0.01, lend_rate: 0.06, exchange_change: 0.0, volatility: 0.1, years: 1.0, leverage: 2.0 }
    }
}

fn carry(i: Carry, notes: &mut Notes) -> Answer {
    let (owed, earned) = ((1.0 + i.borrow_rate).powf(i.years), (1.0 + i.lend_rate).powf(i.years));
    // What is left of own money when the exchange rate ends at `x` of today's.
    let gain = |x: f64| i.leverage * (earned * x - owed);
    let even = owed / earned;
    let ruin = (owed - 1.0 / i.leverage) / earned;
    let spread = i.volatility * i.years.sqrt();
    // Lognormal, with the change that is expected as its average.
    let average = (1.0 + i.exchange_change).powf(i.years);
    let below = |x: f64| if x > 0.0 { cdf(((x / average).ln() + 0.5 * spread * spread) / spread) } else { 0.0 };
    notes.when(ruin <= 0.0, "Your own money covers a fall to 0, so no fall takes all of it.");
    notes.remark(i.lend_rate <= i.borrow_rate, "The interest earned is not above the interest paid: this is no carry trade, but a bet on the exchange rate.");
    let outcomes: Vec<Value> = [-0.3, -0.2, -0.1, -0.05, 0.0, 0.05, 0.1, 0.2]
        .iter()
        .map(|c| json!({ "change": c, "gain": gain(1.0 + c), "chance_of_worse": below(1.0 + c) }))
        .collect();
    Ok(json!({
        "expected": gain(average),
        "if_nothing_moves": gain(1.0),
        "break_even_fall": 1.0 - even,
        "chance_of_loss": below(even),
        "carry_for_risk": (i.lend_rate - i.borrow_rate) / i.volatility,
        "fall_that_takes_everything": if ruin > 0.0 { 1.0 - ruin } else { f64::NAN },
        "outcomes": outcomes,
        "steps": [
            step("One unit owed grows to", "(1 + interest paid) ^ years", owed),
            step("One unit lent grows to", "(1 + interest earned) ^ years", earned),
            step("Exchange rate that breaks even, now at 1", "owed / earned", even),
            step("Expected exchange rate, now at 1", "(1 + expected change) ^ years", average),
            step("Expected gain on own money", "leverage × (earned × exchange rate − owed)", gain(average)),
        ],
    }))
}

#[cfg(test)]
mod tests {
    use super::super::run;
    use super::super::tests::{close, get, near};
    use super::*;

    #[test]
    fn forwards_by_hand() {
        // 1.10·1.025/1.015 = 1.1108374: 108.37 points.
        let v = run("parity", json!({})).unwrap();
        close(&v, "forward", 1.1 * 1.025 / 1.015, 1e-12);
        close(&v, "forward_points", (1.1 * 1.025 / 1.015 - 1.1) / 0.0001, 1e-6);
        // At 1.115 the round trip abroad gives 1.015·1.115/1.1, more than 1.025.
        let q = &v["quoted_forward"];
        close(q, "profit_for_each_unit", 1.015 * 1.115 / 1.1 - 1.025, 1e-12);
        assert!(q["what_to_do"].as_str().unwrap().starts_with("Borrow at home"));
        // At the fair rate there is nothing to do.
        let v = run("parity", json!({"forward": v["forward"]})).unwrap();
        close(&v["quoted_forward"], "profit_for_each_unit", 0.0, 1e-12);
        assert!(v["quoted_forward"]["what_to_do"].as_str().unwrap().starts_with("Nothing"));
        let v = run("parity", json!({"compounding": "continuous", "years": 2})).unwrap();
        close(&v, "forward", 1.1 * 0.04_f64.exp(), 1e-12);
        // A basket of 5.6 at home against 4.8 abroad: 1.16667, 6.06% above 1.10.
        close(&v["price_levels"], "rate_that_makes_prices_equal", 5.6 / 4.8, 1e-12);
        close(&v["price_levels"], "home_money_above_its_worth_by", 5.6 / 4.8 / 1.1 - 1.0, 1e-12);
    }

    #[test]
    fn going_round_three_currencies() {
        // Cross 1.0998·149.95 = 164.91501 to 1.1002·150.05 = 165.08501; the
        // quoted bid of 165.4 is above that ask: 165.4/165.08501 − 1.
        let v = run("cross_rates", json!({})).unwrap();
        close(&v, "cross_bid", 164.91501, 1e-9);
        close(&v, "cross_ask", 165.08501, 1e-9);
        close(&v, "best_profit", (165.4 / 165.08501 - 1.0) * 1e6, 1e-6);
        // Quoted in line with the cross: spreads eat any gain.
        let v = run("cross_rates", json!({"first_third_bid": 164.95, "first_third_ask": 165.05})).unwrap();
        assert_eq!(v["arbitrage"], false);
        close(&v, "best_profit", 0.0, 0.0);
        assert!(run("cross_rates", json!({"first_third_bid": 170})).is_err());
    }

    #[test]
    fn the_rule_by_hand() {
        // Taylor's own case: inflation at its aim of 2% and no gap is 4%.
        let v = run("taylor_rule", json!({"inflation": 0.02, "output_gap": 0})).unwrap();
        close(&v, "rate", 0.04, 1e-15);
        // 2% + 3% + 0.5·1% + 0.5·1% = 6%; half of it and half of 4.5%.
        close(&run("taylor_rule", json!({})).unwrap(), "rate", 0.06, 1e-15);
        close(&run("taylor_rule", json!({"smoothing": 0.5})).unwrap(), "rate", 0.0525, 1e-15);
        let v = run("taylor_rule", json!({"inflation": 0, "output_gap": -0.08})).unwrap();
        close(&v, "rate", 0.0, 0.0);
        assert!(v["note"].is_string());
    }

    #[test]
    fn the_parts_of_growth_add_up() {
        let v = run("growth_accounting", json!({})).unwrap();
        for y in v["growth"].as_array().unwrap().iter().chain([&v["yearly_on_average"]]) {
            near(get(y, "from_capital") + get(y, "from_labour") + get(y, "from_productivity"), get(y, "output"), 1e-15);
        }
        close(&v["productivity"][0], "index", 100.0, 1e-12);
        near(
            get(&v["productivity"][3], "index"),
            100.0 * (3.0 * get(&v["yearly_on_average"], "from_productivity")).exp(),
            1e-10,
        );
        // Twice of everything gives twice the output: nothing is left over.
        let y = |k: f64| json!({"label": "", "output": k, "capital": 3.0 * k, "labour": 5.0 * k});
        let v = run("growth_accounting", json!({"years": [y(1.0), y(2.0)]})).unwrap();
        close(&v["yearly_on_average"], "from_productivity", 0.0, 1e-15);
        close(&v["yearly_on_average"], "output", 2.0_f64.ln(), 1e-15);
        assert!(run("growth_accounting", json!({"years": [{"label": "a"}, {"label": "b"}]}))
            .unwrap_err()
            .contains("missing"));
    }

    #[test]
    fn fisher_both_ways() {
        let v = run("fisher", json!({})).unwrap();
        close(&v, "value", 1.06 / 1.03 - 1.0, 1e-15);
        close(&v, "rough_value", 0.03, 1e-15);
        close(&v, "real_after_tax", 1.048 / 1.03 - 1.0, 1e-15);
        let real = get(&v, "value");
        close(&run("fisher", json!({"find": "nominal", "real": real})).unwrap(), "value", 0.06, 1e-15);
        close(&run("fisher", json!({"find": "inflation", "real": real})).unwrap(), "value", 0.03, 1e-15);
    }

    #[test]
    fn premiums_by_hand() {
        // 150·1.05/5000 = 3.15%, with 5% of growth 8.15%, less 4.2%.
        let v = run("equity_risk_premium", json!({})).unwrap();
        close(&v, "from_payouts_and_growth", 0.0395, 1e-12);
        close(&v, "from_earnings", 0.046 - (1.042 / 1.023 - 1.0), 1e-12);
    }

    #[test]
    fn debt_by_hand() {
        // 60% at 5% interest and 3% growth: 0.6·1.05/1.03 + 0.01 = 62.1650%.
        let ask = json!({"debt": 0.6, "interest": 0.05, "growth": 0.03, "primary_balance": -0.01, "years": 1, "target": 0.6});
        let v = run("debt_dynamics", ask).unwrap();
        close(&v, "debt_at_the_end", 0.63 / 1.03 + 0.01, 1e-15);
        // Level: 0.6·(1.05/1.03 − 1) = 1.165% of surplus. An aim of 60% asks the same.
        close(&v, "balance_that_holds", 0.012 / 1.03, 1e-15);
        close(&v, "balance_for_the_aim", 0.012 / 1.03, 1e-15);
        assert!(v["settles_at"].is_null() && v["note"].as_str().unwrap().contains("doesn't settle"));
        let v = run("debt_dynamics", json!({})).unwrap();
        let path = v["path"].as_array().unwrap();
        for y in path.windows(2) {
            let moved = get(&y[1], "from_interest") + get(&y[1], "from_growth") + get(&y[1], "from_budget");
            near(get(&y[1], "debt") - get(&y[0], "debt"), moved, 1e-15);
        }
        near(get(&path[10], "with_the_aim"), 0.35, 1e-14);
        close(&v, "debt_at_the_end", get(&path[10], "debt"), 0.0);
        // Left alone for long it comes to where it settles, and stays there.
        let from = json!({"debt": v["settles_at"], "years": 50});
        close(&run("debt_dynamics", from).unwrap(), "debt_at_the_end", get(&v, "settles_at"), 1e-13);
        // Growth as high as the interest: every deficit adds up.
        let v = run("debt_dynamics", json!({"interest": 0.05, "growth": 0.05, "years": 10})).unwrap();
        close(&v, "debt_at_the_end", 0.45, 1e-14);
        close(&v, "balance_for_the_aim", 0.005, 1e-15);
    }

    #[test]
    fn carry_by_hand() {
        // 2·(1.06 − 1.01) = 10%; it breaks even at 1.01/1.06, a fall of 4.717%.
        let v = run("carry_trade", json!({})).unwrap();
        close(&v, "expected", 0.1, 1e-14);
        close(&v, "if_nothing_moves", 0.1, 1e-14);
        close(&v, "break_even_fall", 1.0 - 1.01 / 1.06, 1e-15);
        // (ln(1.01/1.06) + 0.005)/0.1 = −0.43319: 33.24% below it.
        close(&v, "chance_of_loss", 0.33244, 1e-5);
        // 0.5 of each 1.01 owed was own money: 0.51/1.06 of today's rate is left.
        close(&v, "fall_that_takes_everything", 1.0 - 0.51 / 1.06, 1e-15);
        assert!(run("carry_trade", json!({"leverage": 0.9})).unwrap()["fall_that_takes_everything"].is_null());
        // A fall that parity calls for leaves nothing to gain.
        let v = run("carry_trade", json!({"exchange_change": 1.01 / 1.06 - 1.0, "years": 3})).unwrap();
        close(&v, "expected", 0.0, 1e-14);
        assert!(run("carry_trade", json!({"lend_rate": 0.0})).unwrap()["note"].as_str().unwrap().contains("no carry trade"));
    }
}
