//! What there is to run, its inputs and its answers, in words for people who
//! aren't statisticians. Forms and results are drawn from this, and requests
//! are checked against it, so a default or a limit is written only here.

use super::data::small_enough;
use super::factors::{BUILT_IN, MOST};
use super::forecast::MODELS;
use super::models::KINDS;
use super::util::{Res, ASSETS, ROWS};
use super::volatility::WAYS;
use serde_json::{json, Map, Value};
use std::sync::OnceLock;

/// Market data and plain numbers, which `Data` reads.
pub const DATA: [&str; 4] = ["bars", "assets", "values", "returns"];

// ---- inputs ----------------------------------------------------------------

fn with(mut v: Value, key: &str, x: Value) -> Value {
    v[key] = x;
    v
}

fn input(key: &str, label: &str, kind: &str, default: Value, about: &str) -> Value {
    json!({ "key": key, "label": label, "type": kind, "default": default, "about": about })
}

fn number(key: &str, label: &str, kind: &str, default: Value, (min, max): (f64, f64), about: &str) -> Value {
    let end = |v: f64| if kind == "integer" { json!(v as i64) } else { json!(v) };
    with(with(input(key, label, kind, default, about), "min", end(min)), "max", end(max))
}

fn choice(key: &str, label: &str, options: &[(&str, &str)], about: &str) -> Value {
    let list: Vec<Value> = options.iter().map(|(v, l)| json!({ "value": v, "label": l })).collect();
    with(input(key, label, "choice", json!(options[0].0), about), "options", json!(list))
}

fn when(v: Value, key: &str, is: &[&str]) -> Value {
    with(v, "when", json!({ "key": key, "is": is }))
}

fn list(key: &str, label: &str, kind: &str, most: usize, about: &str) -> Value {
    with(input(key, label, kind, Value::Null, about), "max_items", json!(most))
}

fn table_in(key: &str, label: &str, columns: Value, most: usize, about: &str) -> Value {
    with(list(key, label, "table", most, about), "columns", columns)
}

/// The market, or the markets, needed; not `sure` where own numbers will do.
fn market(sure: bool) -> Value {
    let v = input("bars", "Market", "bars", Value::Null, "Its bars, oldest first");
    if sure { with(v, "required", json!(true)) } else { v }
}

fn markets(least: usize, most: usize, sure: bool, about: &str) -> Value {
    let v = with(with(input("assets", "Markets", "assets", Value::Null, about), "min_items", json!(least)), "max_items", json!(most));
    if sure { with(v, "required", json!(true)) } else { v }
}

fn own_returns() -> Value {
    list("returns", "Or returns of your own", "rates", ROWS, "Oldest first, instead of a market")
}

fn own_values() -> Value {
    list("values", "Or numbers of your own", "numbers", ROWS, "Oldest first, instead of a market")
}

fn per_year() -> Value {
    number("per_year", "Bars in a year", "number", json!(252), (1.0, 600_000.0), "252 for daily bars of a stock exchange, 365 for daily bars of crypto")
}

fn seed() -> Value {
    number("seed", "Seed", "integer", json!(1), (0.0, 1e9), "The same seed gives the same answer; another shows how much of it is luck")
}

// ---- outputs ---------------------------------------------------------------

fn note(key: &str, label: &str) -> Value {
    json!({ "key": key, "label": label, "show": "note" })
}

fn reading() -> Value {
    note("reading", "What it says")
}

fn notes() -> Value {
    note("notes", "Good to know")
}

fn figure(key: &str, label: &str, kind: &str, about: &str) -> Value {
    json!({ "key": key, "label": label, "type": kind, "about": about })
}

fn columns(c: &[(&str, &str, &str)]) -> Vec<Value> {
    c.iter().map(|(k, l, t)| json!({ "key": k, "label": l, "type": t })).collect()
}

fn table(key: &str, label: &str, c: &[(&str, &str, &str)]) -> Value {
    json!({ "key": key, "label": label, "show": "table", "columns": columns(c) })
}

/// Lines over the rows of the market, the first row at `key`_from.
fn over_rows(key: &str, label: &str, lines: &[(&str, &str, &str)]) -> Value {
    json!({ "key": key, "label": label, "show": "line", "x": "@rows", "first": format!("{}_from", key.split('.').next().unwrap_or(key)), "lines": columns(lines) })
}

fn over(key: &str, label: &str, x: &str, lines: &[(&str, &str, &str)]) -> Value {
    json!({ "key": key, "label": label, "show": "line", "x": x, "x_type": "integer", "lines": columns(lines) })
}

fn bars(key: &str, label: &str, name: &str, value: &str, kind: &str) -> Value {
    json!({ "key": key, "label": label, "show": "bars", "name": name, "value": value, "type": kind })
}

fn bars_of(key: &str, label: &str, kind: &str) -> Value {
    json!({ "key": key, "label": label, "show": "bars", "type": kind })
}

fn matrix(key: &str, label: &str, rows: &str, cols: &str, kind: &str) -> Value {
    json!({ "key": key, "label": label, "show": "matrix", "rows": rows, "cols": cols, "type": kind })
}

fn entry(name: &str, group: &str, label: &str, about: &str, inputs: Vec<Value>, outputs: Vec<Value>) -> Value {
    json!({ "name": name, "group": group, "label": label, "about": about, "inputs": inputs, "outputs": outputs })
}

const P: &str = "The chance of a result like this by luck alone. Below 0.05 is usually taken as a sign that something is there";

/// The figures of a summary, at `key`, as fractions or as plain numbers.
fn summary(key: &str, of: &str, kind: &str) -> Vec<Value> {
    let f = |k: &str, l: &str, t: &str, a: &str| figure(&format!("{key}.{k}"), l, t, a);
    vec![
        f("mean", &format!("Average {of}"), kind, ""),
        f("median", "Middle value", kind, "Half of the values lie below it"),
        f("stdev", "Spread", kind, "Standard deviation: how far values usually lie from the average"),
        f("min", "Lowest", kind, ""),
        f("max", "Highest", kind, ""),
        f("q05", "Low end (5%)", kind, "One value in twenty lies below it"),
        f("q25", "Lower quarter", kind, "One value in four lies below it"),
        f("q75", "Upper quarter", kind, "One value in four lies above it"),
        f("q95", "High end (95%)", kind, "One value in twenty lies above it"),
        f("skew", "Lean", "number", "Skewness: below 0, the extremes are mostly on the low side"),
        f("excess_kurtosis", "Extremes", "number", "Excess kurtosis: 0 for a bell curve; above it, extremes come more often"),
        f("standard_error", "Error of the average", kind, "How far the average itself may be off"),
        f("mean_over_error", "Average over its error", "number", "Beyond 2 or below -2, the average is hardly 0"),
        f("n", "Values", "integer", ""),
    ]
}

fn build() -> Vec<Value> {
    let seasons = "0.05 or less in its chance means the pattern is hardly luck";
    let models: Vec<(&str, &str)> = [("all", "Try them all")].into_iter().chain(MODELS.iter().map(|m| (m.0, m.1))).collect();
    let paths: Vec<(&str, &str, &str)> = MODELS.iter().map(|m| (m.0, m.1, "number")).collect();
    let learners: Vec<(&str, &str)> = [("all", "Try them all")].into_iter().chain(KINDS.iter().map(|k| (k.0, k.1))).collect();
    let made: Vec<(&str, &str)> = [("all", "All of them")].into_iter().chain(BUILT_IN).chain([("none", "None, only my own")]).collect();
    let ics: Vec<(&str, &str, &str)> = BUILT_IN.iter().map(|b| (b.0, b.1, "number")).chain([("own", "Your first own factor", "number")]).collect();
    let ways: Vec<(&str, &str, &str)> = WAYS.iter().map(|w| (w.0, w.1, "rate")).chain([("ewma", "Expected, by decay", "rate")]).collect();
    let garch = [("garch", "GARCH", "rate"), ("gjr_garch", "GJR-GARCH", "rate"), ("egarch", "EGARCH", "rate")];
    let alike = [("first", "Most alike", "number"), ("second", "Second", "number"), ("third", "Third", "number")];
    let after = [("usual", "Usual path", "rate"), ("average", "Average of all matches", "rate"), ("first", "After the most alike", "rate"), ("second", "After the second", "rate"), ("third", "After the third", "rate")];
    let slopes = [("b1", "First series", "number"), ("b2", "Second", "number"), ("b3", "Third", "number"), ("b4", "Fourth", "number"), ("b5", "Fifth", "number")];
    let tests = |more: &[(&'static str, &'static str, &'static str)]| {
        let mut c = vec![("test", "Test", "text"), ("stat", "Statistic", "number"), ("p", "Chance by luck", "number")];
        c.extend(more);
        c
    };
    vec![
        entry("describe", "Tests", "Describe a market", "Average, spread and extremes of its returns, and whether they follow a bell curve, remember the past or come in clusters. For each test a chance below 0.05 means yes, hardly luck.",
            vec![market(false), own_returns(), choice("series", "Look at", &[("returns", "Returns"), ("prices", "Prices")], ""),
                number("lags", "Bars back", "integer", json!(20), (1.0, 100.0), "How far back to look for memory")],
            [vec![reading()], summary("returns", "return", "rate"), summary("prices", "price", "number"),
                vec![table("tests", "Tests", &tests(&[])),
                    over("memory", "Likeness to its own past", "lag", &[("acf", "Autocorrelation", "number"), ("pacf", "Partial autocorrelation", "number"), ("high", "Luck reaches up to here", "number"), ("low", "and down to here", "number")]),
                    figure("durbin_watson", "Durbin-Watson", "number", "2 when neighbours have nothing to do with each other, towards 0 when they are alike, towards 4 when they alternate"),
                    figure("n", "Values looked at", "integer", ""), notes()]].concat()),
        entry("stationarity", "Tests", "Random walk or not?", "Does a price keep coming back to a level, or wander off like a random walk? For the ADF test a low chance speaks for coming back; for the KPSS test a low chance speaks against it.",
            vec![market(false), own_values(), input("trend", "Allow a steady trend", "boolean", json!(false), "Test for coming back to a sloping line, not to a level")],
            vec![reading(),
                table("tests", "Tests", &[("series", "Of the", "text"), ("test", "Test", "text"), ("stat", "Statistic", "number"), ("p", "Chance by luck", "number"), ("crit_5", "Limit at 5%", "number"), ("lags", "Bars back", "integer")]),
                table("variance_ratios", "Variance ratio: 1 for a random walk, above for trends, below for swings back", &[("steps", "Over bars", "integer"), ("ratio", "Ratio", "number"), ("stat", "Statistic", "number"), ("p", "Chance by luck", "number")]),
                figure("hurst.rescaled_range", "Hurst exponent, by range", "number", "0.5 for a random walk, above for trends that last, below for swings back"),
                figure("hurst.dfa", "Hurst exponent, by detrending", "number", "The same measure by another way; trust it when both agree"),
                figure("half_life", "Bars to close half a gap", "number", "Only when it comes back at all. Short with a random walk too: read it with the tests"),
                figure("n", "Rows", "integer", ""), notes()]),
        entry("compare", "Tests", "Compare averages", "Do two or more markets differ in their average return, or groups of numbers in their average? A low chance means the gap is more than luck.",
            vec![markets(1, ASSETS, false, "Their returns are compared"),
                table_in("groups", "Or groups of your own", json!([{ "key": "name", "label": "Name", "type": "text" }, { "key": "values", "label": "Values", "type": "numbers" }]), ASSETS, "Instead of markets"),
                number("mean0", "Average to test against", "number", json!(0), (-1e12, 1e12), "Each average alone is held against this")],
            vec![reading(),
                table("markets", "Average returns", &[("name", "Market", "text"), ("mean", "Average", "rate"), ("low", "At least", "rate"), ("high", "At most", "rate"), ("stdev", "Spread", "rate"), ("t", "t", "number"), ("p", "Chance by luck", "number"), ("n", "Values", "integer")]),
                table("groups", "Averages", &[("name", "Group", "text"), ("mean", "Average", "number"), ("low", "At least", "number"), ("high", "At most", "number"), ("stdev", "Spread", "number"), ("t", "t", "number"), ("p", "Chance by luck", "number"), ("n", "Values", "integer")]),
                table("tests", "Between them", &tests(&[("difference", "Difference", "number"), ("low", "At least", "number"), ("high", "At most", "number"), ("df", "Degrees of freedom", "number")])), notes()]),
        entry("chi_square", "Tests", "Counts against luck", "Does an up day follow an up day more often than luck would have it? Or give counts of your own. A low chance (chi-square test) means the counts are linked, or don't fit what was expected.",
            vec![market(false), list("counts", "Or counts of your own", "numbers", 2_500, "Row after row"),
                number("columns", "Counts in a row", "integer", json!(1), (1.0, 50.0), "For your own counts: 1 tests a single list against what was expected, more tests a table for a link"),
                list("expected", "Expected shares", "numbers", 2_500, "For a single list of your own; all alike when left out")],
            vec![reading(), figure("p", "Chance by luck", "number", P), figure("stat", "Chi-square", "number", ""),
                figure("cramers_v", "Strength of the link", "number", "Cramér's V: 0 for none, 1 for a perfect one"),
                matrix("table", "Counted", "row_names", "column_names", "number"), matrix("expected", "Expected without a link", "row_names", "column_names", "number"),
                table("fit", "Counted and expected", &[("kind", "Kind", "text"), ("count", "Counted", "number"), ("expected", "Expected", "number")]),
                figure("df", "Degrees of freedom", "integer", ""), notes()]),
        entry("multiple_testing", "Tests", "Correct for many tries", "Try twenty ideas and one looks good by luck. This raises the chances (p-values) of many tests for how many there were.",
            vec![with(list("p_values", "Chances (p-values)", "numbers", ROWS, "One for each test, between 0 and 1"), "default", json!([0.001, 0.008, 0.012, 0.03, 0.041, 0.2, 0.35, 0.6, 0.74, 0.9])),
                number("alpha", "Level", "rate", json!(0.05), (0.0001, 0.5), "Chances at or below it count as significant")],
            vec![reading(), bars_of("significant", "Tests that stay significant", "integer"),
                table("tests", "Corrected chances", &[("test", "Test", "integer"), ("p", "As given", "number"), ("bonferroni", "Bonferroni (strictest)", "number"), ("holm", "Holm", "number"), ("benjamini_hochberg", "Benjamini-Hochberg (allows a few false ones)", "number")])]),
        entry("regression", "Relations", "Regression", "How much of a market's returns do others explain, and by how much does it move with each? The first market is explained by the rest. A low chance means an effect is hardly luck.",
            vec![markets(2, 21, false, "The first is explained by the rest"),
                list("y", "Or numbers to explain", "numbers", ROWS, "Instead of markets"),
                table_in("x", "and what may explain them", json!([{ "key": "name", "label": "Name", "type": "text" }, { "key": "values", "label": "Values", "type": "numbers" }]), super::regression::WIDE, "Each as long as the numbers to explain"),
                choice("method", "Method", &[("ols", "Least squares"), ("quantile", "Quantile: a line for the low or high end"), ("logistic", "Logistic: up or not"), ("ridge", "Ridge: all shrunken"), ("lasso", "Lasso: weak ones dropped"), ("elastic_net", "Elastic net: between the two")], ""),
                when(choice("errors", "Errors", &[("newey_west", "Safe for memory and changing size (Newey-West)"), ("white", "Safe for changing size (White)"), ("classic", "Classic")], "What the chances are worked out from"), "method", &["ols"]),
                when(number("lags", "Bars of memory", "integer", Value::Null, (0.0, 100.0), "Chosen by the number of rows when left out"), "errors", &["newey_west"]),
                when(number("tau", "Quantile", "rate", json!(0.5), (0.01, 0.99), "5% draws the line for bad days, 50% for the middle"), "method", &["quantile"]),
                when(number("lambda", "Strength of the shrinking", "number", Value::Null, (0.0, 1e6), "Chosen by trials on the past when left out"), "method", &["ridge", "lasso", "elastic_net"]),
                when(number("l1_ratio", "Share of lasso", "rate", json!(0.5), (0.0, 1.0), ""), "method", &["elastic_net"]),
                number("window", "Rolling window", "integer", json!(0), (0.0, 2_500.0), "Also fit by least squares over the last so many rows, at every row; 0 for no")],
            vec![reading(),
                table("coefficients", "Effects", &[("name", "Series", "text"), ("coef", "Effect", "number"), ("low", "At least", "number"), ("high", "At most", "number"), ("p", "Chance by luck", "number"), ("t", "t", "number"), ("se", "Error", "number"), ("odds_ratio", "Odds multiplied by", "number"), ("inflation", "Overlap with the others (above 10 is much)", "number")]),
                figure("r2", "Explained", "rate", "R²: the share of the movement the series explain, in this sample"),
                figure("adjusted_r2", "Explained, less what luck gives", "rate", "Adjusted R²: lower for each series added"),
                figure("pseudo_r2", "Explained (pseudo R²)", "rate", "The like of R² for this method; it runs lower"),
                figure("whole.p", "All of them together: chance by luck", "number", P), figure("whole.stat", "All of them together: statistic", "number", ""),
                figure("kept", "Series kept", "integer", ""), figure("lambda", "Strength of the shrinking", "number", ""), figure("share_of_ones", "Share of rises", "rate", ""),
                over_rows("rolling", "Effects over time", &slopes), over_rows("rolling", "Explained over time", &[("r2", "Explained", "rate")]),
                json!({ "key": "rolling_own", "label": "Effects over time", "show": "line", "lines": columns(&slopes) }),
                table("residual_tests", "What is left over", &tests(&[])),
                figure("durbin_watson", "Durbin-Watson", "number", "2 when what is left over has no memory"),
                figure("sigma", "Usual error", "number", "How far the line usually misses"),
                figure("aic", "AIC", "number", "To compare fits of the same data: lower is better"), figure("bic", "BIC", "number", "The same, harder on many series"),
                figure("loglik", "Log-likelihood", "number", ""), figure("n", "Rows", "integer", ""), notes()]),
        entry("cointegration", "Relations", "Pairs: do they hold together?", "Two prices may wander, yet their gap keep coming back (cointegration). A low chance speaks for a gap that comes back. Gives the hedge ratio, how far the gap is now, and how fast it closes.",
            vec![markets(2, 6, true, "The first is hedged with the rest"),
                input("log", "Use logarithms of prices", "boolean", json!(true), "The hedge ratio is then in percent for percent"),
                number("z_window", "Rows the gap is judged by", "integer", json!(60), (5.0, 1_000.0), "The z-score compares the gap with its last so many rows"),
                number("johansen_lags", "Changes back in Johansen's test", "integer", json!(1), (0.0, 5.0), ""),
                number("delta", "Step of the moving hedge ratio", "number", Value::Null, (0.0, 1.0), "For two markets: how much the ratio may move from row to row. Chosen for the best fit when left out")],
            vec![reading(),
                figure("latest_z", "Gap now, in spreads", "number", "z-score against the last rows: above 2 or below -2 is far from its average"),
                figure("latest_z_whole", "Gap now, against the whole history", "number", ""),
                figure("reversion.half_life", "Bars to close half the gap", "number", "Only means much when the gap does come back"),
                table("tests", "Does the gap come back? (Engle-Granger)", &tests(&[("crit_5", "Limit at 5%", "number"), ("lags", "Bars back", "integer")])),
                table("hedge", "Hedge ratios", &[("id", "Market", "text"), ("ratio", "For each unit of the first", "number")]),
                figure("constant", "Constant of the hedge", "number", ""),
                over_rows("history", "Gap over time, in spreads", &[("z", "By the last rows", "number"), ("moving_z", "Surprise with a moving ratio", "number")]),
                over_rows("history", "Gap over time", &[("spread", "Gap", "number")]), over_rows("history", "Hedge ratio that moves", &[("ratio", "Ratio", "number")]),
                figure("moving.ratio", "Moving hedge ratio now", "number", "By a Kalman filter, from the past only"), figure("moving.z", "Latest surprise with it", "number", ""), figure("moving.delta", "Its step", "number", ""),
                figure("relations", "Relations found (Johansen)", "integer", "How many mixes of the markets keep to a level"),
                table("johansen", "Johansen's test", &[("at_most", "At most so many relations", "integer"), ("trace", "Statistic", "number"), ("crit_90", "Limit at 10%", "number"), ("crit_95", "Limit at 5%", "number"), ("crit_99", "Limit at 1%", "number"), ("rejected", "Ruled out", "boolean"), ("eigenvalue", "Eigenvalue", "number")]),
                bars("mix", "Steadiest mix (Johansen)", "id", "weight", "number"),
                figure("explained", "Explained by the hedge", "rate", "High between wandering prices even when nothing ties them"),
                figure("reversion.mean", "Average of the gap", "number", ""), figure("reversion.stdev", "Usual size of the gap", "number", ""), figure("reversion.speed", "Speed of return", "number", "Share of the gap closed at a bar, about"), figure("reversion.phi", "Share of the gap left after a bar", "number", ""),
                figure("n", "Rows", "integer", ""), notes()]),
        entry("granger", "Relations", "Who helps to forecast whom?", "Do past returns of one market improve a forecast of another, beyond that one's own past (Granger's test)? A low corrected chance means yes.",
            vec![markets(2, 10, true, "Every pair is tested, both ways"), number("lags", "Bars back", "integer", json!(5), (1.0, 20.0), "")],
            vec![reading(), table("tests", "Tests", &[("from", "Past of", "text"), ("to", "helps", "text"), ("helps", "It does", "boolean"), ("p_corrected", "Chance by luck, corrected", "number"), ("p", "Uncorrected", "number"), ("f", "F", "number")]), figure("n", "Returns", "integer", ""), notes()]),
        entry("lead_lag", "Relations", "Who moves first?", "Slides one market's returns against another's to see at which shift they are most alike. A low corrected chance means the likeness is more than luck.",
            vec![markets(2, 10, true, ""), number("lags", "Most bars of shift", "integer", json!(10), (1.0, 60.0), "")],
            vec![reading(), table("pairs", "Pairs", &[("first", "First", "text"), ("second", "Second", "text"), ("leader", "Leads", "text"), ("best_lag", "Best shift, bars", "integer"), ("best_correlation", "Correlation there", "number"), ("same_time", "Correlation at the same time", "number"), ("p_corrected", "Chance by luck, corrected", "number")]),
                over("profile", "Correlation of the first pair by shift", "lag", &[("correlation", "Correlation", "number")]),
                figure("band", "Luck reaches up to", "number", "Correlations smaller than this are nothing, for a single shift"), figure("n", "Returns", "integer", ""), notes()]),
        entry("pca", "Relations", "Common forces", "Finds the few forces behind many markets (principal components). When one explains most, holding many of them spreads little risk.",
            vec![markets(2, ASSETS, true, ""), input("standardise", "Treat all as equally wild", "boolean", json!(true), "Off, the wildest markets rule the answer")],
            vec![reading(), bars("weights", "First force, by market", "id", "first", "number"),
                table("components", "Forces", &[("number", "Force", "integer"), ("share", "Explains", "rate"), ("cumulative", "With those before", "rate"), ("eigenvalue", "Eigenvalue", "number")]),
                table("weights", "Weights", &[("id", "Market", "text"), ("first", "First force", "number"), ("second", "Second", "number"), ("third", "Third", "number")]),
                over_rows("scores", "Strength of each force over time", &[("first", "First force", "number"), ("second", "Second", "number"), ("third", "Third", "number")]),
                figure("needed_for_90", "Forces needed for 90%", "integer", ""), figure("above_noise", "Forces beyond noise", "integer", "Those larger than pure noise would show (Marchenko-Pastur)"), figure("noise_limit", "Largest eigenvalue of pure noise", "number", ""), figure("n", "Returns", "integer", ""), notes()]),
        entry("clusters", "Relations", "Groups of markets", "Sorts markets into groups that move together.",
            vec![markets(3, ASSETS, true, ""), choice("method", "Method", &[("tree", "Tree: join the nearest, step by step"), ("k_means", "K-means: around centres")], ""),
                when(choice("linkage", "Distance between groups", &[("average", "Average"), ("complete", "Furthest members"), ("single", "Nearest members"), ("ward", "Ward: keep groups tight")], ""), "method", &["tree"]),
                number("groups", "Number of groups", "integer", Value::Null, (2.0, ASSETS as f64), "The number that stands apart best when left out"), seed()],
            vec![reading(), table("groups", "Groups", &[("group", "Group", "integer"), ("members", "Markets", "text"), ("size", "Size", "integer")]),
                matrix("correlation", "Correlations, in the order of the tree", "ids", "ids", "number"),
                figure("silhouette", "How well they stand apart", "number", "Silhouette: near 1 is clear, near 0 is none"),
                table("tried", "Numbers of groups tried", &[("groups", "Groups", "integer"), ("silhouette", "Stand apart", "number")]),
                table("tree", "The tree", &[("step", "Step", "integer"), ("a", "Joins", "text"), ("b", "with", "text"), ("distance", "Distance", "number"), ("size", "Members", "integer")]), notes()]),
        entry("volatility", "Volatility", "Volatility", "How much a market moves in a year, by five ways of measuring, what to expect next, and whether that is much for this market.",
            vec![market(true), number("window", "Bars measured over", "integer", json!(21), (5.0, 500.0), ""), per_year(),
                number("decay", "Memory of the decay", "rate", json!(0.94), (0.5, 0.999), "RiskMetrics' 94% for daily bars: the higher, the slower to forget")],
            vec![reading(), figure("next", "Expected for the next bar", "rate", "A year's worth, by exponential decay"),
                table("estimators", "Volatility of a year", &[("name", "Way of measuring", "text"), ("latest", "Lately", "rate"), ("whole", "Whole history", "rate")]),
                over_rows("history", "Over time", &ways),
                over("cone", "How high it has been, by length of time (cone)", "bars", &[("min", "Lowest", "rate"), ("q25", "Lower quarter", "rate"), ("median", "Middle", "rate"), ("q75", "Upper quarter", "rate"), ("max", "Highest", "rate"), ("now", "Now", "rate")]),
                table("cone", "The cone in numbers", &[("bars", "Bars", "integer"), ("now", "Now", "rate"), ("now_above", "Higher than so much of the past", "rate"), ("min", "Lowest", "rate"), ("q10", "Low end (10%)", "rate"), ("median", "Middle", "rate"), ("q90", "High end (90%)", "rate"), ("max", "Highest", "rate")]),
                figure("share_of_gaps", "Movement between close and open", "rate", "The share of the movement that ranges within the day don't see"), notes()]),
        entry("garch", "Volatility", "Volatility forecast (GARCH)", "Large moves follow large moves. These models learn how fast that fades and foretell the size, not the direction, of moves. A low chance on a gain means it did foretell better.",
            vec![market(false), own_returns(), choice("model", "Model", &[("all", "Try all three"), ("garch", "GARCH"), ("gjr_garch", "GJR-GARCH: falls weigh more"), ("egarch", "EGARCH: in logarithms")], ""),
                choice("distribution", "Shocks", &[("normal", "Bell curve"), ("student", "With more extremes (Student's t)")], ""),
                number("ahead", "Bars ahead", "integer", json!(20), (1.0, 250.0), ""), per_year(), seed()],
            vec![reading(),
                table("models", "Models", &[("model", "Model", "text"), ("next", "Next bar, a year's worth", "rate"), ("long_run", "Settles at", "rate"), ("over_horizon", "Usual move over all bars ahead", "rate"), ("persistence", "Persistence", "number"), ("half_life", "Bars for a shock to halve", "number"),
                    ("gain_on_constant", "Gain on no change, kept-back rows", "number"), ("gain_on_constant_p", "Chance by luck", "number"), ("gain_on_ewma", "Gain on the decay", "number"), ("gain_on_ewma_p", "Chance by luck", "number"),
                    ("clustering_left_p", "Clusters left (low means some)", "number"), ("bic", "BIC (lower is better)", "number"), ("aic", "AIC", "number"), ("loglik", "Log-likelihood", "number")]),
                over("ahead", "Expected, a year's worth", "step", &garch), over_rows("history", "Over time, a year's worth", &garch),
                table("parameters", "Fitted numbers", &[("model", "Model", "text"), ("name", "Name", "text"), ("value", "Value", "number"), ("se", "Error", "number"), ("t", "t", "number")]),
                figure("constant.volatility", "Without a model", "rate", "One volatility for all time"), figure("constant.bic", "BIC without a model", "number", "Lower than the models' means they add nothing"),
                figure("n", "Returns", "integer", ""), notes()]),
        entry("forecast", "Forecasts", "Price forecast, with its record", "Fits well-known forecasting methods and tries each on the past, many times over, against \"no change\". Says plainly when none of them is better, which for prices is the usual answer.",
            vec![market(false), own_values(), choice("model", "Method", &models, ""), number("ahead", "Bars ahead", "integer", json!(10), (1.0, 60.0), ""),
                number("season", "Pattern repeats every", "integer", json!(1), (1.0, 370.0), "Bars: 5 for a week of trading days, 7 for a week of crypto; 1 for none"),
                number("level", "Width of the band", "rate", json!(0.95), (0.5, 0.999), "How often the truth should fall inside"),
                number("origins", "Trials on the past", "integer", json!(20), (5.0, 60.0), ""),
                choice("scale", "Fit on", &[("auto", "Logarithms for prices"), ("log", "Logarithms"), ("plain", "The numbers as they are")], ""),
                when(list("order", "ARIMA order", "numbers", 3, "Three whole numbers p, d, q; chosen for you when left out"), "model", &["arima"]),
                when(number("most_order", "Largest order tried", "integer", json!(2), (0.0, 5.0), "For ARIMA"), "model", &["all", "arima"])],
            vec![reading(), figure("recommended", "Best kept to", "text", "The method that clearly beat \"no change\", or no change itself"),
                over_rows("outlook", "Last bars and forecast", &[("actual", "As it was", "number"), ("forecast", "Forecast", "number"), ("low", "Low end", "number"), ("high", "High end", "number")]),
                figure("shown", "Method shown in the chart", "text", ""), figure("last", "Last value", "number", ""), figure("end.mid", "At the end of the forecast", "number", ""), figure("end.low", "Low end there", "number", ""), figure("end.high", "High end there", "number", ""),
                table("models", "Record on the past", &[("model", "Method", "text"), ("gain", "Nearer than no change by", "rate"), ("clearly", "More than luck", "boolean"), ("p_corrected", "Chance by luck, corrected", "number"), ("mase", "Error against a usual bar's move (MASE)", "number"), ("mae", "Average miss", "number"), ("rmse", "Miss, large ones weighing more", "number"), ("covered", "Truth inside the band", "rate"), ("beats_naive", "Beat no change at all", "boolean"), ("at_end", "Forecast at the end", "number"), ("fitted", "Fitted numbers", "text")]),
                over_rows("paths", "Every method's forecast", &paths), figure("trials", "Trials on the past", "integer", ""), notes()]),
        entry("decompose", "Forecasts", "Trend and season", "Splits a series into a slow trend, a pattern that repeats, and the rest. A low chance means the pattern is hardly luck.",
            vec![market(false), own_values(), number("season", "Pattern repeats every", "integer", json!(5), (2.0, 370.0), "Bars: 5 for a week of trading days, 7 for a week of crypto"),
                input("multiply", "In percent", "boolean", json!(false), "The pattern grows with the level, and is given as a multiple of it")],
            vec![reading(), figure("seasonal_p", "Chance by luck", "number", seasons), figure("seasonal_strength", "Strength of the pattern", "number", "0 for none, 1 for nothing else"), figure("trend_strength", "Strength of the trend", "number", "0 for none, 1 for nothing else"),
                bars("seasonal", "The pattern, by place in the cycle", "place", "effect", "number"), over_rows("history", "Series and trend", &[("actual", "As it was", "number"), ("trend", "Trend", "number")]), over_rows("rest", "What is left", &[("rest", "Rest", "number")]), notes()]),
        entry("similar", "Forecasts", "Times like now", "Finds past stretches whose shape was most like the latest one, shows what came next, and checks on the past whether that ever told anything.",
            vec![market(true), number("window", "Length of the stretch", "integer", json!(30), (5.0, 250.0), "Bars"), number("ahead", "Bars that followed", "integer", json!(10), (1.0, 60.0), ""), number("count", "Matches", "integer", json!(10), (3.0, 50.0), ""),
                choice("method", "Likeness", &[("both", "Both ways"), ("distance", "Bar against bar"), ("warping", "Allowing for haste and delay (time warping)")], ""),
                when(number("band", "Haste or delay allowed", "rate", json!(0.1), (0.0, 0.5), "As a share of the stretch"), "method", &["both", "warping"])],
            vec![reading(),
                table("searches", "What came after the matches", &[("method", "Likeness", "text"), ("mean_after", "Average return", "rate"), ("median_after", "Middle return", "rate"), ("rose", "Rose", "rate"), ("z", "Away from usual, in errors", "number"), ("matches", "Matches", "integer")]),
                figure("usual.mean_after", "Usual average return", "rate", "Over every stretch of the same length, alike or not"), figure("usual.median_after", "Usual middle return", "rate", ""), figure("usual.rose", "Usually rose", "rate", ""), figure("usual.windows", "Stretches counted", "integer", ""),
                figure("track_record.helps", "Did it ever tell anything?", "boolean", ""), figure("track_record.correlation", "Told against came", "number", "Correlation between what the matches said and what came, over past trials: 0 is none"), figure("track_record.p", "Chance by luck", "number", P), figure("track_record.same_side", "Right side", "rate", "Half is what a coin gives"), figure("track_record.trials", "Trials on the past", "integer", ""),
                json!({ "key": "shapes", "label": "Shapes", "show": "line", "lines": ([columns(&[("now", "Now", "number")]), columns(&alike)].concat()) }),
                json!({ "key": "paths", "label": "What came next", "show": "line", "from": 0, "lines": columns(&after) }),
                table("matches", "Matches", &[("method", "Likeness", "text"), ("from", "From", "time"), ("to", "To", "time"), ("distance", "Distance", "number"), ("return_after", "Return after", "rate"), ("from_row", "First row", "integer"), ("to_row", "Last row", "integer")]), notes()]),
        entry("regimes", "Regimes", "Calm and stormy times", "Learns two or more states a market moves between, how long each lasts, and which it is in now (a hidden Markov model).",
            vec![market(false), own_returns(), number("states", "States", "integer", json!(2), (2.0, 4.0), ""), per_year()],
            vec![reading(),
                table("states", "States", &[("name", "State", "text"), ("now", "Sure to be in it now", "rate"), ("next", "In it at the next bar", "rate"), ("volatility", "Volatility of a year", "rate"), ("return_a_year", "Return of a year", "rate"), ("lasts", "Lasts, bars", "number"), ("share", "Share of the time", "rate")]),
                over_rows("chance", "Sure to be in the stormiest", &[("stormiest", "Chance", "rate")]), over_rows("path", "State over time (1 is the calmest)", &[("state", "State", "integer")]),
                matrix("moves", "Chance of moving from a state (row) to a state (column) at each bar", "names", "names", "rate"),
                figure("bic", "BIC with these states", "number", "Lower than with one state means they earn their place"), figure("bic_one_state", "BIC with one state", "number", ""), figure("n", "Returns", "integer", ""), notes()]),
        entry("breaks", "Regimes", "Breaks", "Finds the dates on which a market's volatility, average return or level changed for good.",
            vec![market(false), own_returns(), choice("on", "Change of", &[("volatility", "Volatility"), ("return", "Average return"), ("level", "Price level")], ""),
                number("most", "Most breaks", "integer", json!(5), (1.0, 10.0), ""), number("least", "Shortest stretch between them", "integer", json!(30), (10.0, 1_000.0), "Bars")],
            vec![reading(), table("breaks", "Breaks", &[("time", "First bar of the new stretch", "time"), ("row", "Row", "integer")]),
                table("stretches", "Stretches", &[("from", "From", "time"), ("to", "To", "time"), ("mean", "Average return", "rate"), ("stdev", "Spread", "rate"), ("n", "Bars", "integer"), ("from_row", "First row", "integer")]),
                table("levels", "Stretches", &[("from", "From", "time"), ("to", "To", "time"), ("mean", "Average level", "number"), ("stdev", "Spread", "number"), ("n", "Bars", "integer"), ("from_row", "First row", "integer")]),
                figure("cusum.p", "Any single break at all: chance by luck", "number", "The CUSUM test, which allows for a series that remembers. Below 0.05 speaks for a break"), figure("cusum.time", "Furthest from the average at", "time", ""), figure("cusum.row", "Its row", "integer", ""), figure("cusum.stat", "CUSUM statistic", "number", ""),
                table("scores", "How many breaks earn their place", &[("breaks", "Breaks", "integer"), ("bic", "BIC (lower is better)", "number")]), notes()]),
        entry("anomalies", "Regimes", "Odd bars", "Picks out bars that don't belong: by the size of the return, and by the return, range, gap and volume together.",
            vec![market(false), own_returns(), number("z_limit", "Limit of the z-score", "number", json!(3), (1.0, 20.0), "Spreads away from the average"), number("mad_limit", "Limit by the median", "number", json!(3.5), (1.0, 50.0), "The like of a z-score that a few extremes can't distort"),
                number("forest_limit", "Limit of the forest", "number", json!(0.65), (0.4, 1.0), "Isolation forest: 0.5 is ordinary, near 1 is odd"), number("window", "Judge by the bars before", "integer", json!(0), (0.0, 1_000.0), "So many of them; 0 for the whole history"), number("trees", "Trees in the forest", "integer", json!(100), (10.0, 300.0), ""), seed()],
            vec![reading(), figure("found", "Odd bars", "integer", ""), bars_of("by_method", "Found by each way", "integer"),
                table("anomalies", "Oddest first", &[("time", "Bar", "time"), ("return", "Return", "rate"), ("z", "z-score", "number"), ("mad", "By the median", "number"), ("forest", "Forest", "number"), ("flagged_by", "Found by", "text"), ("row", "Row", "integer")]), notes()]),
        entry("learn", "Machine learning", "Can a machine tell what comes next?", "Teaches several models on past bars and judges them only on bars they haven't seen. Says plainly when none is better than always giving the commoner answer.",
            vec![market(true), choice("target", "Foretell", &[("direction", "Up or down"), ("triple_barrier", "Which comes first: a rise or a fall of a set size"), ("return", "The size of the return")], ""),
                number("ahead", "Bars ahead", "integer", json!(5), (1.0, 60.0), ""), choice("model", "Model", &learners, ""),
                choice("scheme", "Judge by", &[("walk_forward", "Going forward: learn from the past, judge on what follows"), ("purged", "Purged folds: learn from both sides, with gaps")], ""),
                number("folds", "Rounds", "integer", json!(5), (2.0, 10.0), ""), number("embargo", "Gap between lessons and judging", "integer", Value::Null, (0.0, 250.0), "Bars; as many as the bars ahead when left out"),
                when(number("up", "Rise that counts", "number", json!(1), (0.1, 10.0), "Times the move usual over the bars ahead"), "target", &["triple_barrier"]), when(number("down", "Fall that counts", "number", json!(1), (0.1, 10.0), "Times the move usual over the bars ahead"), "target", &["triple_barrier"]),
                number("trees", "Trees", "integer", json!(100), (10.0, 300.0), "For the forest and the boosted trees"), number("depth", "Questions a tree may ask in a row", "integer", json!(4), (1.0, 8.0), ""), number("neighbours", "Neighbours", "integer", json!(0), (0.0, 500.0), "0 for the root of the number of rows"), seed()],
            vec![reading(),
                table("models", "Marks on unseen bars", &[("model", "Model", "text"), ("better", "Better than luck", "boolean"), ("accuracy", "Right", "rate"), ("base_accuracy", "Right without a model", "rate"), ("p_corrected", "Chance by luck, corrected", "number"), ("chance_of_rise", "Chance of a rise from here", "rate"), ("accuracy_in_lessons", "Right on what it learnt from", "rate"), ("auc", "Rises ranked above falls (AUC, 0.5 is luck)", "number"),
                    ("precision", "Right when it says up", "rate"), ("recall", "Rises it caught", "rate"), ("f1", "Both together (F1)", "number"), ("log_loss", "Log loss (lower is better)", "number"), ("log_loss_better", "Lower than without a model", "boolean"), ("brier", "Brier score (lower is better)", "number")]),
                table("return_models", "Marks on unseen bars", &[("model", "Model", "text"), ("better", "Better than luck", "boolean"), ("explained", "Explained beyond the average", "rate"), ("p_corrected", "Chance by luck, corrected", "number"), ("expected_return", "Return expected from here", "rate"), ("explained_in_lessons", "Explained of what it learnt from", "rate"), ("right_side", "Right side", "rate"), ("rank_correlation", "Order told against came", "number"), ("error", "Usual miss", "rate")]),
                figure("baseline.accuracy", "Right without a model", "rate", "Always giving the commoner answer of the past"), figure("baseline.share_of_rises", "Share of rises", "rate", ""), figure("baseline.log_loss", "Log loss without a model", "number", ""), figure("baseline.brier", "Brier score without a model", "number", ""), figure("baseline.error", "Usual miss without a model", "rate", "Always expecting the average return"),
                bars("importance", "What the best model leans on", "name", "loss_added", "number"), figure("importance_of", "Which model that is", "text", "The one with the least loss on unseen bars"),
                table("importance", "The same in numbers", &[("name", "Feature", "text"), ("loss_added", "Loss added when shuffled", "number"), ("error", "Error of that", "number")]),
                bars_of("barriers", "What came first", "integer"),
                table("folds", "Round by round", &[("model", "Model", "text"), ("round", "Round", "integer"), ("accuracy", "Right", "rate"), ("base_accuracy", "Right without a model", "rate"), ("auc", "AUC", "number"), ("rows", "Bars", "integer")]),
                table("splits", "Rounds", &[("round", "Round", "integer"), ("learnt_from", "Learnt from, bars", "integer"), ("judged_on", "Judged on, bars", "integer"), ("from", "Judged from", "time"), ("to", "to", "time")]),
                figure("rows", "Bars with a known answer", "integer", ""), figure("judged_on", "Bars judged on", "integer", ""), figure("gap", "Gap kept, bars", "integer", ""), notes()]),
        entry("factor", "Factors", "Does a factor sort markets?", "Ranks markets each day by a number known that day, such as past return, and sees whether the high ones went on to do better. A low chance means more than luck.",
            vec![markets(6, ASSETS, true, "The more, the surer the answer"), choice("built_in", "Factor", &made, "Momentum: rose most. Reversal: fell most of late. Low volatility: calmest"),
                table_in("factors", "Factors of your own", json!([{ "key": "name", "label": "Factor", "type": "text" }, { "key": "id", "label": "Market", "type": "text" }, { "key": "values", "label": "Values", "type": "numbers" }]), MOST * ASSETS, "A line for each factor and market, with a value for each row"),
                number("lookback", "Bars looked back", "integer", json!(60), (5.0, 500.0), "For the ready-made factors"), number("skip", "Latest bars left out", "integer", json!(0), (0.0, 100.0), "For momentum"),
                number("ahead", "Bars held", "integer", json!(5), (1.0, 60.0), ""), number("groups", "Groups", "integer", json!(3), (2.0, 10.0), "Each needs two markets or more")],
            vec![reading(),
                table("factors", "Factors", &[("name", "Factor", "text"), ("rank_ic", "Rank correlation with what follows (IC)", "number"), ("rank_ic_p", "Chance by luck", "number"), ("rank_ic_t", "t", "number"), ("top_less_bottom", "Highest group less lowest", "rate"), ("gap_p", "Chance by luck", "number"), ("gap_t", "t", "number"), ("above_0", "Days it was right", "rate"), ("in_order", "Groups in order (1 is perfect)", "number"),
                    ("turnover_top", "Highest group replaced each time", "rate"), ("turnover_bottom", "Lowest group replaced each time", "rate"), ("steadiness", "Average over spread", "number"), ("ic", "Plain correlation", "number"), ("ic_t", "t of it", "number"), ("dates", "Days", "integer")]),
                bars("groups", "Average return by group", "name", "return", "rate"), over_rows("history", "Rank correlation, day by day", &ics),
                table("by_horizon", "How it fades", &[("name", "Factor", "text"), ("ahead", "Bars held", "integer"), ("rank_ic", "Rank correlation", "number")]),
                matrix("correlation", "How alike the factors are", "names", "names", "number"), notes()]),
        entry("factor_regression", "Factors", "What drives a return?", "Splits each market's return into its share in a benchmark or in factors (Fama and French), and what is left over, called alpha. A low chance for alpha means the leftover is hardly luck.",
            vec![markets(1, ASSETS, true, ""), input("market", "Benchmark", "series", Value::Null, "Its closing prices; needed unless you give factors"),
                table_in("factor_returns", "Returns of factors", json!([{ "key": "name", "label": "Factor", "type": "text" }, { "key": "values", "label": "Returns", "type": "rates" }]), 10, "One return for each row after the first"),
                list("risk_free", "Risk-free returns", "rates", ROWS, "Taken off the market's return, one for each row after the first"), per_year()],
            vec![reading(), table("markets", "Markets", &[("id", "Market", "text"), ("alpha_a_year", "Left over in a year (alpha)", "rate"), ("alpha_p", "Chance by luck", "number"), ("alpha_t", "t", "number"), ("explained", "Explained", "rate"), ("own_risk_a_year", "Own risk of a year", "rate")]),
                table("exposures", "Exposures", &[("id", "Market", "text"), ("factor", "To", "text"), ("coef", "Moves with it by (beta)", "number"), ("p", "Chance by luck", "number"), ("t", "t", "number"), ("se", "Error", "number")]), figure("n", "Returns", "integer", ""), notes()]),
    ]
}

/// All there is, built once.
pub fn catalogue() -> &'static Vec<Value> {
    static ALL: OnceLock<Vec<Value>> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut all = build();
        // An empty explanation is none.
        for e in &mut all {
            for part in ["inputs", "outputs"] {
                for v in e[part].as_array_mut().into_iter().flatten().filter_map(Value::as_object_mut) {
                    if v.get("about").is_some_and(|a| a == "") {
                        v.remove("about");
                    }
                }
            }
        }
        all
    })
}

// ---- requests --------------------------------------------------------------

/// A value held against its input: of the right kind, and within its limits.
fn checked(spec: &Value, v: Value) -> Res<Value> {
    let label = spec["label"].as_str().unwrap_or_default();
    let range = |x: f64| -> Res<()> {
        let (lo, hi) = (spec["min"].as_f64().unwrap_or(f64::MIN), spec["max"].as_f64().unwrap_or(f64::MAX));
        if (lo..=hi).contains(&x) { Ok(()) } else { Err(format!("{label} must be between {lo} and {hi}")) }
    };
    match spec["type"].as_str().unwrap_or_default() {
        _ if v.is_null() => Ok(v),
        "integer" => {
            let x = v.as_f64().filter(|x| x.fract() == 0.0).ok_or_else(|| format!("{label} must be a whole number"))?;
            range(x)?;
            Ok(json!(x as i64))
        }
        "number" | "rate" | "money" => {
            range(v.as_f64().ok_or_else(|| format!("{label} must be a number"))?)?;
            Ok(v)
        }
        "boolean" => v.is_boolean().then_some(v).ok_or_else(|| format!("{label} must be true or false")),
        "choice" => {
            let known: Vec<&str> = spec["options"].as_array().into_iter().flatten().filter_map(|o| o["value"].as_str()).collect();
            if v.as_str().is_some_and(|s| known.contains(&s)) { Ok(v) } else { Err(format!("{label} must be one of: {}", known.join(", "))) }
        }
        _ => {
            small_enough(&v, label)?;
            let long = v.as_array().ok_or_else(|| format!("{label} must be a list"))?.len();
            let most = spec["max_items"].as_u64().map_or(ROWS, |m| m as usize);
            if long > most { Err(format!("{label} has {long} items; the limit is {most}")) } else { Ok(v) }
        }
    }
}

/// The entry of a name, and what is asked of it: every input there, those left
/// out by their default. Market data must have been taken out, and `given`
/// says which kinds there were.
pub fn fill(name: &str, mut asked: Map<String, Value>, given: &[&str]) -> Res<Value> {
    let entry = catalogue().iter().find(|e| e["name"] == name).ok_or_else(|| {
        let all: Vec<&str> = catalogue().iter().filter_map(|e| e["name"].as_str()).collect();
        format!("there is no '{name}'; there are {}", all.join(", "))
    })?;
    let inputs = entry["inputs"].as_array().map(Vec::as_slice).unwrap_or_default();
    let known: Vec<&str> = inputs.iter().filter_map(|i| i["key"].as_str()).collect();
    if let Some(k) = asked.keys().map(String::as_str).chain(given.iter().copied()).find(|k| !known.contains(k)) {
        return Err(format!("'{name}' takes no '{k}'; it takes {}", known.join(", ")));
    }
    let mut out = Map::new();
    for spec in inputs {
        let key = spec["key"].as_str().unwrap_or_default();
        if !DATA.contains(&key) {
            let v = asked.remove(key).filter(|v| !v.is_null()).unwrap_or_else(|| spec["default"].clone());
            out.insert(key.into(), checked(spec, v)?);
        }
    }
    Ok(Value::Object(out))
}
