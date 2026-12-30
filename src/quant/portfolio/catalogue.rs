//! The names `run` knows, with their inputs and outputs, so that one page can
//! draw the forms and the results of all of Quant Lab. The format is shared by
//! its four modules. `run` takes its defaults and limits from here too.
//!
//! Rates are fractions: 0.05 is 5%.

use serde_json::{json, Map, Value};

/// Keys that work but that a form can't draw: for programs that call `run`.
const ALSO: [(&str, &str); 2] = [("attribution", "periods"), ("irr", "dates")];

// ---- inputs ----------------------------------------------------------------

fn with(mut v: Value, more: Value) -> Value {
    if let (Some(a), Value::Object(b)) = (v.as_object_mut(), more) {
        a.extend(b);
    }
    v
}

fn input(key: &str, label: &str, kind: &str, default: Value, about: &str) -> Value {
    json!({ "key": key, "label": label, "type": kind, "default": default, "about": about })
}

/// A number, rate or amount of money between two others.
fn sized(kind: &str, key: &str, label: &str, default: impl Into<Value>, range: (f64, f64), about: &str) -> Value {
    with(input(key, label, kind, default.into(), about), json!({ "min": range.0, "max": range.1 }))
}

fn number(key: &str, label: &str, default: impl Into<Value>, range: (f64, f64), about: &str) -> Value {
    sized("number", key, label, default, range, about)
}

fn rate(key: &str, label: &str, default: impl Into<Value>, range: (f64, f64), about: &str) -> Value {
    sized("rate", key, label, default, range, about)
}

fn money(key: &str, label: &str, default: impl Into<Value>, range: (f64, f64), about: &str) -> Value {
    sized("money", key, label, default, range, about)
}

fn integer(key: &str, label: &str, default: impl Into<Value>, range: (u64, u64), about: &str) -> Value {
    with(input(key, label, "integer", default.into(), about), json!({ "min": range.0, "max": range.1 }))
}

/// The first option is the default.
fn choice(key: &str, label: &str, options: &[(&str, &str)], about: &str) -> Value {
    let list: Vec<Value> = options.iter().map(|(v, l)| json!({ "value": v, "label": l })).collect();
    with(input(key, label, "choice", json!(options[0].0), about), json!({ "options": list }))
}

fn per_asset(key: &str, label: &str, of: &str, about: &str) -> Value {
    with(input(key, label, "per_asset", Value::Null, about), json!({ "of": of }))
}

fn list(key: &str, label: &str, kind: &str, default: Value, most: usize, about: &str) -> Value {
    with(input(key, label, kind, default, about), json!({ "max_items": most }))
}

fn table(key: &str, label: &str, default: Value, most: usize, columns: Vec<Value>, about: &str) -> Value {
    with(list(key, label, "table", default, most, about), json!({ "columns": columns }))
}

fn required(v: Value) -> Value {
    with(v, json!({ "required": true }))
}

/// Only asked for when another input has one of these values.
fn when(v: Value, key: &str, is: &[&str]) -> Value {
    with(v, json!({ "when": { "key": key, "is": is } }))
}

fn market(needed: bool) -> Vec<Value> {
    let assets = input("assets", "Assets", "assets", Value::Null, "Closing prices of each asset for the same days, oldest first: at most 50 assets of 5,000 rows.");
    vec![
        if needed { required(assets) } else { assets },
        input("benchmark", "Benchmark", "series", Value::Null, "An index to compare with, for the same days."),
        number("periods_per_year", "Periods a year", 252.0, (1.0, 525_600.0), "Rows of prices in a year: 252 for trading days, 365 for crypto days, 52 for weeks, 12 for months."),
    ]
}

fn risk_free() -> Value {
    rate("risk_free", "Risk-free rate", 0.0, (-0.5, 5.0), "What cash earns in a year.")
}

const RISK_MODELS: [(&str, &str); 4] = [
    ("sample", "As measured"),
    ("ledoit_wolf", "Steadied (Ledoit-Wolf shrinkage)"),
    ("exponential", "Recent days count more"),
    ("semi", "Falls only (semicovariance)"),
];

fn estimates() -> Vec<Value> {
    let models = [RISK_MODELS[1], RISK_MODELS[0], RISK_MODELS[2], RISK_MODELS[3]];
    vec![
        choice("returns_model", "Expected returns", &[("mean", "Average of the history"), ("exponential", "Average, recent days count more"), ("capm", "From the benchmark (CAPM)")], "How the return of each asset in the coming year is guessed. CAPM pays an asset for how strongly it moves with the benchmark."),
        when(rate("market_return", "Benchmark's return", Value::Null, (-1.0, 10.0), "Yearly return you expect of the benchmark; its own average when left out."), "returns_model", &["capm"]),
        per_asset("expected_returns", "Your own expected returns", "rate", "Yearly returns you expect yourself. They replace the guess for the assets you fill in."),
        choice("covariance_model", "Risk measure", &models, "How the assets' risks, and how they move together, are measured. The steadied one is safer with many assets or little history."),
        number("half_life", "Half-life in periods", 63.0, (1.0, 5_000.0), "Where recent days count more: a day this many periods ago counts for half."),
        risk_free(),
        rate("downside_target", "Least return wanted", 0.0, (-1.0, 10.0), "Where only falls count: days below this yearly return are falls."),
    ]
}

fn limits() -> Vec<Value> {
    vec![
        input("long_only", "Only buy, never sell short", "boolean", json!(true), "Off allows weights below 0: assets that are borrowed and sold."),
        per_asset("lower", "Lowest weight", "rate", "Least weight of each asset. When left out: 0, or -100% when selling short is allowed."),
        per_asset("upper", "Highest weight", "rate", "Most weight of each asset; 100% when left out."),
        table("groups", "Group limits", Value::Null, 100, vec![
            input("name", "Name", "text", Value::Null, "What to call the group."),
            required(input("assets", "Assets", "text", Value::Null, "Ids with commas between them.")),
            rate("min", "At least", Value::Null, (-100.0, 100.0), "Least weight of the group together."),
            rate("max", "At most", Value::Null, (-100.0, 100.0), "Most weight of the group together."),
        ], "Limits for several assets together, such as all banks."),
        rate("net", "Money to invest", Value::Null, (-10.0, 10.0), "What the weights add up to: 100% when left out, or 0% for a market-neutral portfolio."),
        rate("max_gross", "Most bought and sold short together", Value::Null, (0.0, 100.0), "100% bought and 50% sold short make 150%. No limit when left out, or 200% for a market-neutral portfolio."),
        number("l2", "Spread the weights", 0.0, (0.0, 1_000.0), "0 is off; 0.01 to 1 pulls the weights towards each other (L2 regularisation). Added to every asset's yearly variance, or times the squared weights to a CVaR, CDaR or semivariance."),
        rate("turnover_cost", "Cost of trading", 0.0, (0.0, 10.0), "What it costs to trade, as a part of the amount. Keeps the answer near the weights you have now."),
        per_asset("current_weights", "Weights now", "rate", "What you hold now, to count the trades from."),
    ]
}

// ---- outputs ---------------------------------------------------------------

fn figure(key: &str, label: &str, kind: &str, about: &str) -> Value {
    json!({ "key": key, "label": label, "type": kind, "about": about })
}

fn columns(list: &[(&str, &str, &str)]) -> Vec<Value> {
    list.iter().map(|(k, l, t)| json!({ "key": k, "label": l, "type": t })).collect()
}

fn grid(key: &str, label: &str, list: &[(&str, &str, &str)]) -> Value {
    json!({ "key": key, "label": label, "show": "table", "columns": columns(list) })
}

fn bars(key: &str, label: &str, value: &str, kind: &str) -> Value {
    json!({ "key": key, "label": label, "show": "bars", "name": "id", "value": value, "type": kind })
}

fn lines(key: &str, label: &str, x: &str, x_type: &str, list: &[(&str, &str, &str)]) -> Value {
    json!({ "key": key, "label": label, "show": "line", "x": x, "x_type": x_type, "lines": columns(list) })
}

/// Lines whose points are the rows of the market data, from row 0.
fn dated(key: &str, label: &str, list: &[(&str, &str, &str)]) -> Value {
    json!({ "key": key, "label": label, "show": "line", "x": "@rows", "lines": columns(list) })
}

fn matrix(key: &str, label: &str, rows: &str, cols: &str, kind: &str) -> Value {
    json!({ "key": key, "label": label, "show": "matrix", "rows": rows, "cols": cols, "type": kind })
}

fn note(key: &str, label: &str) -> Value {
    json!({ "key": key, "label": label, "show": "note" })
}

fn notes() -> Value {
    note("notes", "Good to know")
}

fn entry(name: &str, group: &str, label: &str, about: &str, inputs: Vec<Vec<Value>>, outputs: Vec<Value>) -> Value {
    json!({ "name": name, "group": group, "label": label, "about": about, "inputs": inputs.concat(), "outputs": outputs })
}

const BUILD: &str = "Build a portfolio";
const CHECK: &str = "Check a portfolio";
const PLAN: &str = "Plan your money";

const SHARPE: &str = "Return above the risk-free rate for each unit of volatility. Higher is better.";
const VOLATILITY: &str = "How much the yearly return swings around its average (one standard deviation).";
const EXPECTED: &str = "Expected in the coming year. A guess from the past, not a promise.";

fn optimise() -> Value {
    const VIEWS: &[&str] = &["black_litterman"];
    let method = choice("method", "Method", &[
        ("min_variance", "Lowest volatility"),
        ("max_sharpe", "Most return for its risk (Sharpe)"),
        ("target_return", "Lowest volatility for a return"),
        ("target_volatility", "Highest return for a volatility"),
        ("max_utility", "Return minus a price for risk"),
        ("equal", "Equal weights"),
        ("inverse_volatility", "Less of what swings more"),
        ("risk_parity", "Equal risk from each asset"),
        ("max_diversification", "Most diversified"),
        ("hierarchical", "Hierarchical risk parity"),
        ("black_litterman", "Your views (Black-Litterman)"),
        ("min_cvar", "Smallest loss on the worst days (CVaR)"),
        ("min_cdar", "Smallest deep drawdowns (CDaR)"),
        ("min_semivariance", "Smallest falls (semivariance)"),
        ("min_tracking_error", "Closest to the benchmark"),
        ("market_neutral", "Market neutral"),
    ], "What the weights should be best at.");
    entry("optimise", BUILD, "Best weights", "Finds how much to put in each asset, by the method you choose and within your limits.", vec![
        market(true),
        vec![
            method,
            when(rate("target_return", "Target return", Value::Null, (-1.0, 100.0), "Yearly return the mix must be expected to bring at least. When left out: for “lowest volatility for a return” half way between the calmest and the highest, for the others none."),
                "method", &["target_return", "min_cvar", "min_cdar", "min_semivariance", "min_tracking_error"]),
            when(rate("target_volatility", "Target volatility", Value::Null, (0.0, 100.0), "Yearly volatility the mix may have at most. When left out: half way between the calmest mix and the one with the highest return."), "method", &["target_volatility"]),
            when(number("risk_aversion", "Price of risk", 2.5, (0.001, 10_000.0), "Half of this times the variance is taken off the return: 1 is bold, 10 is careful."), "method", &["max_utility", "market_neutral", "black_litterman"]),
            when(per_asset("risk_budgets", "Shares of the risk", "rate", "How much of the risk each asset may bring; equal when left out."), "method", &["risk_parity"]),
            when(rate("confidence", "Confidence", 0.95, (0.5, 0.9999), "95% looks at the worst 5% of the days."), "method", &["min_cvar", "min_cdar"]),
            when(choice("linkage", "Distance between clusters", &[("single", "Between nearest members"), ("average", "Average of all members"), ("complete", "Between furthest members")], "How it is decided which assets are alike."), "method", &["hierarchical"]),
            when(input("beta_neutral", "Also cancel the benchmark's moves", "boolean", json!(false), "Makes the portfolio's beta to the benchmark 0. Needs a benchmark."), "method", &["market_neutral"]),
            when(table("views", "Your views", Value::Null, 100, vec![
                input("asset", "Asset", "text", Value::Null, "Id of the asset the view is about."),
                input("over", "Better than", "text", Value::Null, "Leave empty for the asset's own return, or give the asset it beats."),
                required(rate("return", "By how much a year", Value::Null, (-100.0, 100.0), "The asset's yearly return, or how much more it returns than the other.")),
                rate("confidence", "How sure", 0.5, (0.0, 1.0), "0% changes nothing, 100% takes the view as a fact."),
            ], "What you believe about returns. The rest is taken from the market."), "method", VIEWS),
            when(per_asset("market_weights", "Size in the market", "money", "Market value of each asset, in any unit; equal when left out."), "method", VIEWS),
            when(number("tau", "Doubt about the market", 0.05, (1e-6, 10.0), "How unsure the market's own returns are (tau). Small numbers such as 0.05 are usual."), "method", VIEWS),
            when(choice("posterior_method", "Method after the views", &[("max_sharpe", "Most return for its risk (Sharpe)"), ("max_utility", "Return minus a price for risk"), ("min_variance", "Lowest volatility")], "What is done with the returns that come out."), "method", VIEWS),
        ],
        estimates(), limits(),
    ], vec![
        bars("assets", "Weights", "weight", "rate"),
        figure("expected_return", "Expected return", "rate", EXPECTED),
        figure("volatility", "Volatility", "rate", VOLATILITY),
        figure("sharpe", "Sharpe ratio", "number", SHARPE),
        notes(),
        grid("assets", "Assets", &[("id", "Asset", "text"), ("weight", "Weight", "rate"), ("risk_share", "Share of the risk", "rate"), ("risk_budget", "Risk asked for", "rate"), ("expected_return", "Expected return", "rate"), ("volatility", "Volatility", "rate")]),
        grid("black_litterman.assets", "Returns before and after your views", &[("id", "Asset", "text"), ("market_weight", "Weight in the market", "rate"), ("prior_return", "Return the market implies", "rate"), ("posterior_return", "Return after your views", "rate")]),
        grid("black_litterman.views", "Your views", &[("asked", "Your view", "rate"), ("prior", "The market's", "rate"), ("posterior", "Used", "rate")]),
        note("order", "Assets, like next to like"),
        figure("history.cvar", "Average loss on the worst days", "rate", "Mean loss on the worst days of this history (CVaR), with these weights. With 95% confidence those are the worst 5%."),
        figure("history.cdar", "Average deep drawdown", "rate", "Mean of the worst drawdowns of this history (CDaR), without compounding."),
        figure("history.downside_deviation", "Downside volatility", "rate", "Yearly volatility of the falls alone."),
        figure("history.tracking_error", "Distance to the benchmark", "rate", "Yearly volatility of the difference to the benchmark (tracking error)."),
        figure("history.confidence", "Confidence of those losses", "rate", "95% looks at the worst 5%."),
        figure("effective_bets", "Independent bets", "number", "How many separate sources of risk the mix amounts to."),
        figure("diversification_ratio", "Diversification", "number", "The assets' own volatilities over that of the mix: 1 is no diversification at all."),
        figure("net", "Weights together", "rate", "What the weights add up to."),
        figure("gross", "Bought and sold short together", "rate", "The weights' sizes added up."),
        figure("turnover", "To trade", "rate", "Bought and sold together, from the weights you have now."),
        figure("shrinkage", "Steadying", "rate", "How far the measured risks were moved towards one common correlation."),
        figure("periods", "Periods of history", "integer", "Returns the numbers are made from."),
    ])
}

fn frontier() -> Value {
    let point = |key: &str, label: &str| vec![
        json!({ "key": format!("{key}.weights"), "label": format!("{label}: weights"), "show": "bars", "type": "rate" }),
        figure(&format!("{key}.expected_return"), &format!("{label}: expected return"), "rate", EXPECTED),
        figure(&format!("{key}.volatility"), &format!("{label}: volatility"), "rate", VOLATILITY),
        figure(&format!("{key}.sharpe"), &format!("{label}: Sharpe ratio"), "number", SHARPE),
    ];
    entry("frontier", BUILD, "Return against risk", "Draws the lowest volatility there is for each return, from the calmest mix to the one with the highest return: the efficient frontier.", vec![
        market(true),
        vec![integer("points", "Points", 20, (2, 100), "Portfolios on the line.")],
        estimates(), limits(),
    ], [
        vec![lines("points", "Best return for each volatility", "volatility", "rate", &[("expected_return", "Expected return", "rate")]), notes()],
        point("max_sharpe", "Most return for its risk"),
        point("min_variance", "Calmest mix"),
        vec![
            with(matrix("mix.rows", "Weights along the line, by return", "mix.returns", "ids", "rate"), json!({ "rows_type": "rate" })),
            grid("points", "Points of the line", &[("expected_return", "Expected return", "rate"), ("volatility", "Volatility", "rate"), ("sharpe", "Sharpe ratio", "number")]),
            grid("assets", "Assets on their own", &[("id", "Asset", "text"), ("expected_return", "Expected return", "rate"), ("volatility", "Volatility", "rate")]),
            figure("shrinkage", "Steadying", "rate", "How far the measured risks were moved towards one common correlation."),
            figure("periods", "Periods of history", "integer", "Returns the numbers are made from."),
        ],
    ].concat())
}

fn risk() -> Value {
    entry("risk", CHECK, "What can be lost", "Says how much a portfolio may lose, which assets that comes from, and what past and imagined crises would do to it.", vec![
        market(true),
        vec![
            per_asset("weights", "Weights", "rate", "Weight of each asset; equal when left out."),
            money("value", "Portfolio value", 10_000.0, (1e-6, 1e18), "Money in the portfolio, to show losses in money."),
            rate("confidence", "Confidence", 0.95, (0.5, 0.9999), "95% asks for the loss that is passed on 5% of the days."),
            integer("horizon", "Periods ahead", 1, (1, 252), "Over how many periods the loss builds up."),
            choice("simulation", "Simulated days", &[("normal", "Drawn from a bell curve"), ("bootstrap", "Drawn from the history")], "Where the days of the simulated futures come from."),
            integer("simulations", "Simulations", 10_000, (100, 100_000), "Futures to draw."),
            integer("seed", "Seed", 42, (0, u32::MAX as u64), "The same number gives the same futures again."),
            choice("covariance_model", "Risk measure", &RISK_MODELS, "How the assets' risks, and how they move together, are measured."),
            when(number("half_life", "Half-life in periods", 63.0, (1.0, 5_000.0), "A day this many periods ago counts for half."), "covariance_model", &["exponential"]),
            table("shocks", "Imagined crises", Value::Null, 500, vec![
                input("name", "Crisis", "text", Value::Null, "Lines with the same name are one crisis."),
                input("asset", "Asset", "text", Value::Null, "Id of an asset that moves."),
                rate("shock", "It moves by", Value::Null, (-1.0, 100.0), "-20% is a fall of a fifth."),
                rate("benchmark", "Benchmark moves by", Value::Null, (-1.0, 100.0), "Assets that aren't named follow the benchmark as strongly as they did in the past."),
            ], "What would happen if…"),
            list("windows", "Lengths of bad times", "numbers", json!([1, 5, 21]), 10, "The worst stretches of the history are looked up for each of these numbers of periods."),
            integer("worst", "Bad times to show", 5, (1, 20), "Of each length."),
        ],
    ], vec![
        grid("measures", "Loss that is rarely passed", &[("label", "Way to count", "text"), ("var", "Loss passed rarely (VaR)", "rate"), ("cvar", "Average loss beyond it (CVaR)", "rate"), ("var_value", "VaR in money", "money"), ("cvar_value", "CVaR in money", "money")]),
        notes(),
        bars("assets", "Where the risk comes from", "risk_share", "rate"),
        figure("volatility", "Volatility", "rate", VOLATILITY),
        figure("expected_return", "Average return", "rate", "Yearly average of the history."),
        figure("chance_of_loss", "Chance of any loss", "rate", "That the portfolio is lower at the end of the periods ahead, if returns follow a bell curve."),
        figure("beta", "Beta", "number", "How much the portfolio moves when the benchmark moves by 1."),
        figure("diversification_ratio", "Diversification", "number", "The assets' own volatilities over that of the mix: 1 is no diversification at all."),
        figure("effective_bets", "Independent bets", "number", "How many separate sources of risk the mix amounts to."),
        figure("effective_assets", "Assets that count", "number", "Number of equal positions that would be as concentrated."),
        grid("assets", "Risk of each asset", &[
            ("id", "Asset", "text"), ("weight", "Weight", "rate"), ("volatility", "Volatility", "rate"), ("beta", "Beta", "number"), ("risk_share", "Share of the volatility", "rate"),
            ("component_var", "Part of the VaR", "rate"), ("component_var_share", "Share of the VaR", "rate"), ("component_cvar", "Part of the CVaR", "rate"), ("component_cvar_share", "Share of the CVaR", "rate"),
            ("marginal_var", "VaR added by 100% more", "rate"), ("incremental_var", "VaR saved without it", "rate"),
        ]),
        grid("stress.shocks", "Imagined crises", &[("name", "Crisis", "text"), ("result", "Result", "rate"), ("result_value", "In money", "money")]),
        grid("stress.windows", "Worst times of the history", &[("periods", "Periods", "integer"), ("from_row", "From", "row"), ("to_row", "To", "row"), ("result", "Result", "rate"), ("result_value", "In money", "money"), ("benchmark", "Benchmark", "rate")]),
        matrix("correlation.rows", "How the assets move together (correlation)", "correlation.ids", "correlation.ids", "number"),
        figure("skew", "Lean of the returns", "number", "Skewness: below 0, large falls are more common than large rises."),
        figure("excess_kurtosis", "Fatness of the tails", "number", "Excess kurtosis: above 0, extreme days are more common than in a bell curve."),
        figure("periods", "Periods of history", "integer", "Returns the numbers are made from."),
    ])
}

fn performance() -> Value {
    entry("performance", CHECK, "How it did", "Measures how a portfolio did: returns, ratios, drawdowns and the comparison with a benchmark.", vec![
        market(false),
        vec![
            per_asset("weights", "Weights", "rate", "Weight of each asset; equal when left out."),
            choice("rebalance", "Weights put back", &[("every_period", "Every period"), ("never", "Never: bought once and left alone")], "Prices move the weights. This says whether they are put back."),
            risk_free(),
            rate("target", "Least return wanted", 0.0, (-1.0, 10.0), "Yearly return below which a period counts against the Sortino and Omega ratios."),
            integer("worst", "Drawdowns to show", 5, (1, 50), "How many of the deepest are listed."),
            list("values", "Or the portfolio's own values", "numbers", Value::Null, super::MAX_ROWS, "Values over time, used instead of the assets."),
            list("returns", "Or the portfolio's own returns", "rates", Value::Null, super::MAX_ROWS, "Return of each period, used instead of the assets."),
        ],
    ], vec![
        dated("", "Growth of 1", &[("values", "Value", "money")]),
        figure("total_return", "Total return", "rate", "Over the whole time."),
        figure("cagr", "Yearly growth", "rate", "Steady yearly growth that ends at the same value (CAGR)."),
        figure("volatility", "Volatility", "rate", VOLATILITY),
        figure("sharpe", "Sharpe ratio", "number", SHARPE),
        figure("max_drawdown", "Deepest drawdown", "rate", "Largest fall from a high."),
        notes(),
        dated("", "Below the last high", &[("drawdowns", "Drawdown", "rate")]),
        figure("sortino", "Sortino ratio", "number", "Like Sharpe, but only falls below the least return count as risk."),
        figure("calmar", "Calmar ratio", "number", "Yearly growth over the deepest drawdown."),
        figure("omega", "Omega ratio", "number", "Gains above the least return over losses below it. Above 1 the gains are larger."),
        figure("ulcer_index", "Ulcer index", "rate", "Typical depth below the last high, with deep ones counting more."),
        figure("benchmark.return", "Benchmark: average yearly return", "rate", "Average return of a period times periods a year."),
        figure("benchmark.volatility", "Benchmark: volatility", "rate", VOLATILITY),
        figure("benchmark.sharpe", "Benchmark: Sharpe ratio", "number", SHARPE),
        figure("benchmark.beta", "Beta", "number", "How much the portfolio moves when the benchmark moves by 1."),
        figure("benchmark.jensen_alpha", "Alpha", "rate", "Yearly return above what the beta alone explains (Jensen)."),
        figure("benchmark.information_ratio", "Information ratio", "number", "Return above the benchmark for each unit of distance to it."),
        figure("benchmark.tracking_error", "Distance to the benchmark", "rate", "Yearly volatility of the difference (tracking error)."),
        figure("benchmark.treynor", "Treynor ratio", "number", "Return above the risk-free rate for each unit of beta."),
        figure("benchmark.m2", "Return at the benchmark's risk", "rate", "What the portfolio would return with the benchmark's volatility (M2)."),
        figure("benchmark.up_capture", "Share of the rises", "rate", "The portfolio's mean return when the benchmark rose, over the benchmark's."),
        figure("benchmark.down_capture", "Share of the falls", "rate", "The same when it fell. Lower is better."),
        figure("benchmark.correlation", "Correlation", "number", "From -1 (opposite) to 1 (together)."),
        grid("worst_drawdowns", "Deepest drawdowns", &[("depth", "Depth", "rate"), ("peak_row", "High", "row"), ("trough_row", "Low", "row"), ("recovery_row", "Back at the high", "row"), ("periods_down", "Periods down", "integer"), ("periods_back", "Periods back up", "integer")]),
        figure("return", "Average yearly return", "rate", "Average return of a period times periods a year, without compounding."),
        figure("downside_deviation", "Downside volatility", "rate", "Yearly volatility below the least return wanted."),
        figure("best_period", "Best period", "rate", "Highest return of one period."),
        figure("worst_period", "Worst period", "rate", "Lowest return of one period."),
        figure("share_of_gains", "Periods that gained", "rate", "Periods with a return above 0."),
        figure("skew", "Lean of the returns", "number", "Skewness: below 0, large falls are more common than large rises."),
        figure("excess_kurtosis", "Fatness of the tails", "number", "Excess kurtosis: above 0, extreme periods are more common than in a bell curve."),
        figure("periods", "Periods", "integer", "Returns the numbers are made from."),
    ])
}

fn attribution() -> Value {
    let sample = json!([
        { "name": "Banks", "portfolio_weight": 0.5, "benchmark_weight": 0.4, "portfolio_return": 0.08, "benchmark_return": 0.06 },
        { "name": "Mining", "portfolio_weight": 0.3, "benchmark_weight": 0.35, "portfolio_return": 0.02, "benchmark_return": 0.04 },
        { "name": "Consumer", "portfolio_weight": 0.2, "benchmark_weight": 0.25, "portfolio_return": 0.05, "benchmark_return": 0.03 },
    ]);
    entry("attribution", CHECK, "Why it beat the benchmark, or didn't", "Splits the difference to the benchmark into the choice of groups and the choice within them (Brinson-Fachler).", vec![vec![
        table("groups", "Groups", sample, 5_000, vec![
            required(input("name", "Group", "text", Value::Null, "A sector, country or kind of asset.")),
            input("period", "Period", "text", Value::Null, "Leave empty for one period. Lines with the same period belong together, and periods are linked in the order they come (Cariño)."),
            rate("portfolio_weight", "Your weight", 0.0, (-100.0, 100.0), "Of the portfolio, at the start of the period."),
            rate("benchmark_weight", "Benchmark's weight", 0.0, (-100.0, 100.0), "Of the benchmark, at the start of the period."),
            rate("portfolio_return", "Your return", Value::Null, (-1.0, 1_000.0), "Of your assets in this group."),
            rate("benchmark_return", "Benchmark's return", Value::Null, (-1.0, 1_000.0), "Of the benchmark's assets in this group."),
        ], "The weights must add up to 100% on both sides."),
    ]], vec![
        figure("difference", "Difference", "rate", "The portfolio's return minus the benchmark's."),
        figure("allocation", "From the choice of groups", "rate", "Holding more of the groups that did well (allocation)."),
        figure("selection", "From the choice within groups", "rate", "Holding better assets than the benchmark in a group (selection)."),
        figure("interaction", "From both together", "rate", "Holding more of a group where your choice was also better (interaction)."),
        figure("portfolio_return", "Portfolio", "rate", "Return of the portfolio."),
        figure("benchmark_return", "Benchmark", "rate", "Return of the benchmark."),
        json!({ "key": "groups", "label": "Gained or lost by each group", "show": "bars", "name": "name", "value": "total", "type": "rate" }),
        grid("groups", "Groups", &[("name", "Group", "text"), ("allocation", "Choice of groups", "rate"), ("selection", "Choice within", "rate"), ("interaction", "Both together", "rate"), ("total", "Together", "rate")]),
        grid("periods", "Periods", &[("period", "Period", "text"), ("portfolio_return", "Portfolio", "rate"), ("benchmark_return", "Benchmark", "rate"), ("difference", "Difference", "rate")]),
    ])
}

fn project() -> Value {
    entry("project", PLAN, "Savings and retirement", "Simulates how savings may grow, and how long they last once you live on them.", vec![vec![
        money("start", "Savings now", 10_000.0, (0.0, 1e15), "Money there is today."),
        money("monthly_saving", "Saved a month", 500.0, (0.0, 1e12), "Added at the end of every month of the saving years."),
        rate("saving_growth", "Growth of saving", 0.0, (-0.5, 1.0), "How much more is saved each year than the year before."),
        integer("years", "Years of saving", 30, (0, 100), "Years before the spending starts."),
        money("goal", "Goal", 300_000.0, (0.0, 1e15), "Money wanted when the saving ends, in today's prices."),
        money("monthly_spending", "Spent a month", 2_000.0, (0.0, 1e12), "Taken out every month afterwards, in today's prices."),
        integer("spending_years", "Years of spending", 25, (0, 100), "Years the money must last."),
        rate("expected_return", "Expected return", 0.07, (-0.9, 5.0), "Average growth of a year."),
        rate("volatility", "Volatility", 0.15, (0.0, 5.0), VOLATILITY),
        rate("inflation", "Inflation", 0.02, (-0.2, 5.0), "Yearly rise of prices."),
        integer("simulations", "Simulations", 5_000, (100, 100_000), "Futures to draw; over many years fewer fit."),
        integer("seed", "Seed", 42, (0, u32::MAX as u64), "The same number gives the same futures again."),
    ]], vec![
        lines("years", "Money at the end of each year", "year", "integer", &[("p95", "Lucky (1 in 20 do better)", "money"), ("p75", "Good (1 in 4 do better)", "money"), ("p50", "Middle", "money"), ("p25", "Poor (1 in 4 do worse)", "money"), ("p5", "Unlucky (1 in 20 do worse)", "money")]),
        figure("chance_of_goal", "Chance to reach the goal", "rate", "Futures with the goal reached when the saving ends."),
        figure("chance_it_lasts", "Chance the money lasts", "rate", "Futures in which it never runs out."),
        figure("median_year_it_runs_out", "Runs out in year", "number", "Middle of the futures in which it does run out."),
        figure("paid_in", "Paid in", "money", "Savings now and all that is saved later."),
        grid("years", "Year by year", &[("year", "Year", "integer"), ("p5", "Unlucky", "money"), ("p50", "Middle", "money"), ("p95", "Lucky", "money"), ("p50_todays_money", "Middle, in today's prices", "money"), ("mean", "Average", "money"), ("steady", "Without ups and downs", "money"), ("empty", "Futures with nothing left", "rate")]),
        figure("simulations", "Futures drawn", "integer", "Simulations."),
    ])
}

pub fn catalogue() -> Value {
    json!([
        optimise(),
        frontier(),
        entry("estimates", BUILD, "Returns and risks", "Shows the expected returns, volatilities and correlations that the optimiser works with.", vec![market(true), estimates()], vec![
            grid("assets", "Assets", &[("id", "Asset", "text"), ("expected_return", "Expected return", "rate"), ("volatility", "Volatility", "rate"), ("sharpe", "Sharpe ratio", "number"), ("mean_return", "Average of the history", "rate")]),
            notes(),
            matrix("correlation", "How the assets move together (correlation)", "ids", "ids", "number"),
            matrix("covariance", "Yearly covariance", "ids", "ids", "number"),
            figure("shrinkage", "Steadying", "rate", "How far the measured risks were moved towards one common correlation."),
            figure("repaired", "Repaired", "boolean", "Whether the measured risks contradicted each other and were mended."),
            figure("periods", "Periods of history", "integer", "Returns the numbers are made from."),
        ]),
        entry("allocate", BUILD, "Whole shares to buy", "Turns weights and an amount of cash into whole lots to buy.", vec![
            market(false).into_iter().filter(|i| i["key"] == "assets").collect(),
            vec![
                money("cash", "Cash", 1_000_000.0, (1e-6, 1e15), "Money to invest, in the currency of the prices. All prices must be in that currency."),
                per_asset("weights", "Weights", "rate", "Part of the cash for each asset; equal when left out."),
                per_asset("lot", "Shares in a lot", "money", "Smallest number that can be bought: 1 when left out, 100 on the Indonesian exchange."),
                per_asset("prices", "Prices", "money", "Your own prices; the last close is used when left out."),
            ],
        ], vec![
            grid("holdings", "To buy", &[("id", "Asset", "text"), ("shares", "Shares", "number"), ("lots", "Lots", "number"), ("price", "Price", "money"), ("cost", "Cost", "money"), ("weight", "Weight", "rate"), ("wanted_weight", "Weight wanted", "rate")]),
            figure("spent", "Spent", "money", "Cost of it all, without fees."),
            figure("cash_left", "Cash left", "money", "Too little for another lot, or better kept."),
            figure("weight_error", "Typical miss", "rate", "How far the weights are from what was wanted."),
            notes(),
        ]),
        risk(),
        performance(),
        attribution(),
        project(),
        entry("irr", PLAN, "Yearly return of your payments", "Finds the yearly rate at which the money you put in and took out balances (IRR, or XIRR with dates).", vec![vec![
            required(table("flows", "Payments", json!([
                { "date": "2024-01-02", "amount": -10_000.0 }, { "date": "2024-07-01", "amount": -5_000.0 },
                { "date": "2025-03-03", "amount": 2_000.0 }, { "date": "2025-12-30", "amount": 15_500.0 },
            ]), super::MAX_ROWS, vec![
                input("date", "Date", "date", Value::Null, "Leave all of them empty when payments are evenly spaced."),
                required(money("amount", "Amount", Value::Null, (-1e15, 1e15), "Below 0 for money you put in, above 0 for money you took out or could take out now.")),
            ], "In any order when they have dates.")),
            number("periods_per_year", "Payments a year", 12.0, (1.0, 525_600.0), "Only used without dates: 12 when they are a month apart."),
        ]], vec![
            figure("yearly_rate", "Yearly return", "rate", "The steady yearly return that makes the payments balance."),
            figure("rate", "Return of a period", "rate", "The same for the time between two payments."),
            figure("gain", "Gain", "money", "All that came out minus all that went in."),
            notes(),
            grid("all_rates", "Rates that fit", &[("yearly_rate", "Yearly return", "rate")]),
        ]),
        entry("skill", PLAN, "What your forecasts are worth", "Turns how good your forecasts are and how many you make into the return to expect above the benchmark (the fundamental law of active management).", vec![vec![
            number("skill", "Skill (information coefficient)", 0.05, (-1.0, 1.0), "Correlation between what you forecast and what happened. 0 is guessing; 0.05 is already good."),
            number("breadth", "Independent bets a year", 100.0, (1.0, 1_000_000.0), "Forecasts a year that have nothing to do with each other."),
            number("freedom", "Freedom to act on them", 0.6, (0.0, 1.0), "Transfer coefficient: 1 when nothing limits you, about 0.6 when you can only buy."),
            rate("active_risk", "Active risk", 0.04, (0.0, 2.0), "How much your yearly return may swing around the benchmark's."),
            number("benchmark_sharpe", "Benchmark's Sharpe ratio", 0.4, (-5.0, 5.0), SHARPE),
            rate("benchmark_volatility", "Benchmark's volatility", 0.15, (0.0001, 5.0), VOLATILITY),
        ]], vec![
            figure("information_ratio", "Information ratio", "number", "Return above the benchmark for each unit of active risk. 0.5 is good, 1 is exceptional."),
            figure("active_return", "Return above the benchmark", "rate", "Expected in a year at the active risk you set, before costs."),
            figure("right_calls", "Up or down called right", "rate", "How often that skill gets the direction right, when all bets are of one size."),
            figure("sharpe", "Sharpe ratio with your forecasts", "number", "Of the benchmark and your bets together."),
            figure("best_active_risk", "Active risk that suits best", "rate", "Where the Sharpe ratio is highest."),
            figure("best_sharpe", "Sharpe ratio at its best", "number", "At that active risk."),
            lines("bets", "Information ratio by number of bets", "bets", "number", &[("information_ratio", "Information ratio", "number")]),
            grid("years", "Chance to be ahead of the benchmark", &[("years", "After years", "number"), ("chance_ahead", "Chance", "rate")]),
            notes(),
        ]),
    ])
}

// ---- checking --------------------------------------------------------------

/// The input with every default filled in, or `Err` for a key that doesn't
/// exist and a number or choice outside its limits.
pub fn complete(name: &str, given: Value) -> Result<Value, String> {
    let list = catalogue();
    let entry = list.as_array().into_iter().flatten().find(|e| e["name"] == name).ok_or_else(|| format!("There is no portfolio tool “{}”.", super::short(name)))?;
    let Value::Object(mut given) = given else {
        return Err("The input must be an object.".into());
    };
    let mut out = Map::new();
    for (_, key) in ALSO.iter().filter(|a| a.0 == name) {
        out.extend(given.remove(*key).map(|v| (key.to_string(), v)));
    }
    out.extend(fill(&entry["inputs"], &mut given)?);
    match given.keys().next() {
        Some(k) => Err(format!("There is no input “{}” here.", super::short(k))),
        None => Ok(Value::Object(out)),
    }
}

/// Takes what `fields` ask for out of `given`.
fn fill(fields: &Value, given: &mut Map<String, Value>) -> Result<Map<String, Value>, String> {
    let mut out = Map::new();
    for field in fields.as_array().into_iter().flatten() {
        let key = field["key"].as_str().unwrap_or_default();
        let label = field["label"].as_str().unwrap_or_default();
        let v = match given.remove(key).filter(|v| !v.is_null()) {
            None if field["required"] == true && field["default"].is_null() => return Err(format!("“{label}” ({key}) is missing.")),
            None => field["default"].clone(),
            Some(v) => check(v, field).map_err(|e| format!("“{label}” ({key}) {e}"))?,
        };
        out.insert(key.into(), v);
    }
    Ok(out)
}

fn check(v: Value, field: &Value) -> Result<Value, String> {
    let kind = field["type"].as_str().unwrap_or_default();
    match kind {
        "number" | "rate" | "money" | "integer" => {
            let x = v.as_f64().ok_or("must be a number.")?;
            let (min, max) = (field["min"].as_f64().unwrap_or(f64::MIN), field["max"].as_f64().unwrap_or(f64::MAX));
            if !(min..=max).contains(&x) {
                let show = |x: f64| if kind == "rate" { super::limits::percent(x) } else { x.to_string() };
                return Err(format!("must be between {} and {}.", show(min), show(max)));
            }
            if kind != "integer" {
                return Ok(json!(x));
            }
            // 10000.0 is as whole as 10000.
            if x.fract() == 0.0 { Ok(json!(x as u64)) } else { Err("must be a whole number.".into()) }
        }
        "boolean" if !v.is_boolean() => Err("must be true or false.".into()),
        "choice" => {
            let options: Vec<&str> = field["options"].as_array().into_iter().flatten().filter_map(|o| o["value"].as_str()).collect();
            if v.as_str().is_some_and(|s| options.contains(&s)) { Ok(v) } else { Err(format!("must be one of {}.", options.join(", "))) }
        }
        // An asset left empty in the form has no number of its own.
        "per_asset" => Ok(match v {
            Value::Object(mut m) => {
                m.retain(|_, v| !v.is_null() && v.as_str() != Some(""));
                if m.is_empty() { Value::Null } else { Value::Object(m) }
            }
            v => v,
        }),
        "assets" | "series" | "numbers" | "rates" | "table" => {
            let Value::Array(items) = v else { return Err("must be a list.".into()) };
            let most = field["max_items"].as_u64().map_or(super::MAX_ROWS, |m| m as usize);
            if items.len() > most {
                return Err(format!("has {} rows; at most {most} are allowed.", items.len()));
            }
            if kind != "table" {
                return Ok(Value::Array(items));
            }
            items.into_iter().enumerate().map(|(k, row)| {
                // Other shapes than objects are read, or refused, further on.
                let Value::Object(mut row) = row else { return Ok(row) };
                // An empty cell is no answer. What isn't a column stays, for
                // the reader to take or refuse.
                row.retain(|_, v| !v.is_null() && v.as_str() != Some(""));
                let filled = fill(&field["columns"], &mut row).map_err(|e| format!("row {}: {e}", k + 1))?;
                row.extend(filled.into_iter().filter(|(_, v)| !v.is_null()));
                Ok(Value::Object(row))
            }).collect()
        }
        _ => Ok(v),
    }
}
