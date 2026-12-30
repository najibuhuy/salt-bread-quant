//! What a young company is worth before it earns, who owns it after each
//! round, and who gets what when it is sold.

use super::tool::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const SCENARIOS: &[Field] = &[
    text("name", "Case"),
    rate("probability", "Chance", 0.0, 1.0),
    amount("exit_value", "Value when sold"),
    number("years", "Years until then", 0.0, 50.0),
];

const FACTORS: &[Field] = &[
    text("name", "Factor"),
    rate("weight", "Weight", 0.0, 1.0),
    rate("score", "Next to the average start-up (1 is equal)", 0.0, 5.0),
];

const RISKS: &[Field] = &[text("name", "Risk"), whole("score", "From −2 (very bad) to 2 (very good)", -2.0, 2.0)];

const HOLDERS: &[Field] = &[text("name", "Holder"), count("shares", "Shares")];

const ROUNDS: &[Field] = &[
    text("name", "Round"),
    amount("investment", "Money raised"),
    price("pre_money", "Value before the money"),
    rate("pool", "Options free after the round, of all shares", 0.0, 0.9),
];

const CLASSES: &[Field] = &[
    text("name", "Class"),
    choice(
        "kind",
        "Kind",
        &[
            ("common", "Common shares or options"),
            ("preferred", "Preferred: its money back, or its shares"),
            ("participating", "Preferred: its money back and its shares"),
            ("capped", "The same, up to a limit"),
        ],
    ),
    count("shares", "Shares"),
    amount("invested", "Money put in"),
    number("preference", "Paid first, times the money put in", 0.0, 100.0).blank(1.0),
    number("cap", "Limit, times the money put in", 0.0, 1_000.0).blank(3.0),
    whole("rank", "Rank (1 is paid first)", 1.0, 100.0).blank(1.0),
    amount("strike", "Options: price to exercise"),
];

pub const TOOLS: &[Tool] = &[
    Tool {
        name: "vc_method",
        label: "Venture capital method",
        group: "Start-ups",
        about: "Works back from what the company may sell for to what an investor can pay today for the return they want, with later rounds taking their share.",
        source: "Sahlman and Scherlis (1987), A method for valuing high-risk, long-term investments, Harvard Business School",
        fields: &[
            amount("exit_figure", "Sales or profit when sold"),
            number("exit_multiple", "Multiple paid for it", 0.0, 1_000.0),
            YEARS.called("Years until the sale"),
            rate("target_return", "Return wanted a year", 0.0, 10.0),
            amount("investment", "Money invested now"),
            rates("later_rounds", "Share of the company each later round takes", 0.0, 0.99).entries(0, 20),
            positive("shares", "Shares now"),
        ],
        outputs: || {
            vec![
                out::told("pre_money", "Value before the money", "money", "The most the investor can agree the company is worth today."),
                out::one("post_money", "Value with the money in it", "money"),
                out::one("investor_owns_now", "The investor must hold now", "rate"),
                out::told("investor_owns_at_the_sale", "And at the sale", "rate", "What is left of it after later rounds, just enough for the return wanted."),
                out::one("kept_through_later_rounds", "Kept through later rounds", "rate"),
                out::one("new_shares", "New shares", "number"),
                out::one("price_per_share", "Price of one", "money"),
                out::steps(),
            ]
        },
        defaults: || json!(Venture::default()),
        run: |v, n| venture(parse(v)?, n),
    },
    Tool {
        name: "first_chicago",
        label: "First Chicago method",
        group: "Start-ups",
        about: "Values the company in a good, a middling and a bad case, and weighs the three by their chance.",
        source: "The scenario method named after the venture arm of First Chicago Corporation",
        fields: &[
            table("cases", "Cases", 1, 20, SCENARIOS),
            rate("discount_rate", "Return wanted a year", 0.0, 10.0),
            amount("investment", "Money invested now"),
        ],
        outputs: || {
            vec![
                out::one("pre_money", "Value before the money", "money"),
                out::one("post_money", "Value with the money in it", "money"),
                out::one("investor_owns", "The investor should hold", "rate"),
                out::table("cases", "The cases", &[
                    ("name", "Case", "text"), ("chance", "Chance", "rate"), ("exit_value", "Value when sold", "money"),
                    ("years", "Years until then", "number"),
                    ("discount_factor", "Discount factor", "number"), ("value_today", "Worth today", "money"),
                    ("adds", "Adds", "money"),
                ]),
            ]
        },
        defaults: || json!(Chicago::default()),
        run: |v, n| chicago(parse(v)?, n),
    },
    Tool {
        name: "berkus",
        label: "Berkus method",
        group: "Start-ups",
        about: "Adds up to a fixed sum for each of five things a start-up without sales can already have.",
        source: "Dave Berkus, The Berkus Method (up to half a million dollars for each)",
        fields: &[
            amount("most_each", "Most for each"),
            rate("idea", "Sound idea", 0.0, 1.0),
            rate("prototype", "Prototype", 0.0, 1.0),
            rate("team", "Good team", 0.0, 1.0),
            rate("relationships", "Partners and first customers", 0.0, 1.0),
            rate("sales", "Launch or first sales", 0.0, 1.0),
        ],
        outputs: || {
            vec![
                out::one("pre_money", "Value before the money", "money"),
                out::bars("parts", "What each thing adds", "name", "adds", "money"),
                out::table("parts", "The five things", &[("name", "Thing", "text"), ("score", "There so far", "rate"), ("adds", "Adds", "money")]),
                out::one("most_possible", "Most this method can give", "money"),
            ]
        },
        defaults: || json!(Berkus::default()),
        run: |v, _| berkus(parse(v)?),
    },
    Tool {
        name: "scorecard",
        label: "Scorecard method",
        group: "Start-ups",
        about: "Takes the usual value of start-ups in the region and moves it by how this one compares on team, market, product and the rest.",
        source: "Bill Payne, the scorecard valuation methodology, with its usual weights",
        fields: &[amount("average", "Usual value before the money"), table("factors", "Factors", 1, 30, FACTORS)],
        outputs: || {
            vec![
                out::one("pre_money", "Value before the money", "money"),
                out::told("factor", "Next to the usual start-up", "number", "1 is worth as much as the usual one."),
                out::bars("factors", "What moves the value", "name", "moves_value_by", "money"),
                out::table("factors", "The factors", &[
                    ("name", "Factor", "text"), ("weight", "Weight", "rate"), ("score", "Next to the usual", "rate"),
                    ("adds", "Weight times score", "number"), ("moves_value_by", "Moves the value by", "money"),
                ]),
            ]
        },
        defaults: || json!(Scorecard::default()),
        run: |v, _| scorecard(parse(v)?),
    },
    Tool {
        name: "risk_factors",
        label: "Risk factor summation",
        group: "Start-ups",
        about: "Takes the usual value of start-ups in the region and adds or takes off a fixed sum for each of twelve risks.",
        source: "Ohio TechAngels, the risk factor summation method (a quarter of a million dollars a step)",
        fields: &[amount("average", "Usual value before the money"), amount("step", "Sum for each step"), table("risks", "Risks", 1, 30, RISKS)],
        outputs: || {
            vec![
                out::one("pre_money", "Value before the money", "money"),
                out::one("sum_of_scores", "Sum of the scores", "integer"),
                out::one("moves_value_by", "Moves the usual value by", "money"),
                out::bars("risks", "What each risk adds", "name", "adds", "money"),
                out::table("risks", "The risks", &[("name", "Risk", "text"), ("score", "Score", "integer"), ("adds", "Adds", "money")]),
            ]
        },
        defaults: || json!(Risks::default()),
        run: |v, n| risks(parse(v)?, n),
    },
    Tool {
        name: "cap_table",
        label: "Cap table through the rounds",
        group: "Start-ups",
        about: "Follows who owns how much of the company after each round, with the option pool topped up before the new money comes in.",
        source: "Feld and Mendelson, Venture Deals (the pool counts in the value before the money)",
        fields: &[
            table("holders", "Holders at the start", 1, 50, HOLDERS),
            count("pool_shares", "Free options at the start"),
            table("rounds", "Rounds", 0, 20, ROUNDS),
        ],
        outputs: || {
            vec![
                out::table("owners", "Who owns it in the end", &[("name", "Holder", "text"), ("shares", "Shares", "number"), ("owns", "Owns", "rate"), ("value", "Worth at the last price", "money")]),
                out::told("first_holders_own.now", "The holders at the start still own", "rate", "Their part of all shares, free options included."),
                out::one("first_holders_own.then", "At the start they owned", "rate"),
                out::matrix("ownership.values", "Who owns how much after each round", "ownership.holders", "ownership.rounds", "rate"),
                out::table("rounds", "The rounds", &[
                    ("name", "Round", "text"), ("investment", "Money raised", "money"),
                    ("pre_money", "Value before it", "money"), ("post_money", "Value after it", "money"),
                    ("price_per_share", "Price of a share", "money"), ("new_shares", "New shares", "number"),
                    ("options_added", "Options added", "number"), ("shares_after", "Shares afterwards", "number"),
                    ("pre_money_without_new_options", "Old shares valued at", "money"),
                    ("old_holders_diluted_by", "Old holders give up", "rate"),
                ]),
                out::one("shares", "Shares in the end, options included", "number"),
            ]
        },
        defaults: || json!(CapTable::default()),
        run: |v, _| cap_table(parse(v)?),
    },
    Tool {
        name: "liquidation",
        label: "Liquidation waterfall",
        group: "Start-ups",
        about: "Shares out the price of a sale among lenders, preferred and common, each preferred taking its money back or its shares, whichever is more.",
        source: "Metrick and Yasuda, Venture Capital and the Finance of Innovation (exit diagrams)",
        fields: &[amount("proceeds", "Price of the sale"), amount("debts", "Debts and costs, paid first"), table("classes", "Classes of shares", 1, 30, CLASSES)],
        outputs: || {
            vec![
                out::table("classes", "Who gets what", &[
                    ("name", "Class", "text"), ("gets", "Gets", "money"), ("takes", "As", "text"),
                    ("share_of_proceeds", "Of the price", "rate"), ("per_share", "For one share", "money"),
                    ("times_its_money", "For each one put in", "number"),
                ]),
                out::bars("classes", "What each class gets", "name", "gets", "money"),
                out::one("to_lenders", "To lenders", "money"),
                out::one("to_holders", "To all holders", "money"),
                out::one("value_of_a_common_share", "Value of a common share", "money"),
                out::lines("by_proceeds", "Who gets the price of the sale, by its size", ("proceeds", "money"), &[("to_lenders", "Lenders", "money"), ("to_preferred", "Preferred", "money"), ("to_common", "Common", "money")]),
                out::table("turning_points", "Where something changes", &[("proceeds", "At a price of", "money"), ("what", "What", "text")]),
                out::matrix("by_class.values", "What each class gets (across), by the price of the sale (down)", "by_class.proceeds", "by_class.classes", "money"),
                out::told("unclaimed", "Left unclaimed", "money", "Money nobody has a right to, because no class with shares is left."),
            ]
        },
        defaults: || json!(Liquidation::default()),
        run: |v, n| liquidation(parse(v)?, n),
    },
];

// ---- values before there are earnings --------------------------------------

#[derive(Serialize, Deserialize)]
struct Venture {
    exit_figure: f64,
    exit_multiple: f64,
    years: usize,
    target_return: f64,
    investment: f64,
    later_rounds: Vec<f64>,
    shares: f64,
}

impl Default for Venture {
    fn default() -> Self {
        Self {
            exit_figure: 10e6,
            exit_multiple: 8.0,
            years: 5,
            target_return: 0.5,
            investment: 3e6,
            later_rounds: vec![0.2, 0.15],
            shares: 1e6,
        }
    }
}

fn venture(i: Venture, notes: &mut Notes) -> Answer {
    let exit = i.exit_figure * i.exit_multiple;
    let growth = (1.0 + i.target_return).powi(i.years as i32);
    let kept: f64 = i.later_rounds.iter().map(|d| 1.0 - d).product();
    let after = exit * kept / growth;
    let needed = i.investment * growth;
    let (end, now) = (needed / exit, i.investment / after);
    let fits = now < 1.0;
    notes.when(exit == 0.0, "A sale at nothing gives no return, so there is no price an investor can pay.");
    notes.when(
        exit > 0.0 && !fits,
        "The return wanted takes more than the whole company: the sale is too small, or the investment too large.",
    );
    // Shares so that the new ones are that part of all of them.
    let new = if fits { i.shares * now / (1.0 - now) } else { f64::NAN };
    notes.when(i.investment == 0.0, "Without an investment there are no new shares to price.");
    Ok(json!({
        "pre_money": after - i.investment,
        "post_money": after,
        "investor_owns_now": now,
        "investor_owns_at_the_sale": end,
        "kept_through_later_rounds": kept,
        "new_shares": new,
        "price_per_share": i.investment / new,
        "steps": [
            step("Value when sold", "figure × multiple", exit),
            step("Money wanted back", "investment × (1 + return) ^ years", needed),
            step("Part of the company needed then", "money wanted back / value when sold", end),
            step("Kept through later rounds", "product of (1 − share each takes)", kept),
            step("Part needed now", "part needed then / kept", now),
            step("Value after the money", "investment / part needed now", after),
            step("Value before the money", "that − investment", after - i.investment),
        ],
    }))
}

#[derive(Serialize, Deserialize)]
struct Case {
    name: String,
    probability: f64,
    exit_value: f64,
    years: f64,
}

#[derive(Serialize, Deserialize)]
struct Chicago {
    cases: Vec<Case>,
    discount_rate: f64,
    investment: f64,
}

impl Default for Chicago {
    fn default() -> Self {
        let c = |name: &str, probability, exit_value| Case { name: name.into(), probability, exit_value, years: 5.0 };
        Self {
            cases: vec![c("Good", 0.25, 120e6), c("Middling", 0.45, 40e6), c("Bad", 0.3, 4e6)],
            discount_rate: 0.3,
            investment: 3e6,
        }
    }
}

fn adds_to_one(what: &str, total: f64) -> Result<(), String> {
    if (total - 1.0).abs() > 1e-6 {
        return Err(format!("The {what} must add up to 1; they add up to {total}."));
    }
    Ok(())
}

fn chicago(i: Chicago, notes: &mut Notes) -> Answer {
    adds_to_one("chances", i.cases.iter().map(|c| c.probability).sum())?;
    let mut value = 0.0;
    let rows: Vec<Value> = i
        .cases
        .iter()
        .map(|c| {
            let factor = (1.0 + i.discount_rate).powf(-c.years);
            let today = c.exit_value * factor;
            value += today * c.probability;
            json!({"name": c.name, "chance": c.probability, "exit_value": c.exit_value, "years": c.years, "discount_factor": factor, "value_today": today, "adds": today * c.probability})
        })
        .collect();
    let owns = i.investment / value;
    notes.when(value == 0.0, "Every case is worth nothing, so there is no price an investor can pay.");
    notes.remark(owns > 1.0, "The investment is more than the company is worth.");
    // The value found is of the company with the money in it.
    Ok(json!({"post_money": value, "pre_money": value - i.investment, "investor_owns": owns, "cases": rows}))
}

#[derive(Serialize, Deserialize)]
struct Berkus {
    most_each: f64,
    idea: f64,
    prototype: f64,
    team: f64,
    relationships: f64,
    sales: f64,
}

impl Default for Berkus {
    fn default() -> Self {
        Self { most_each: 500_000.0, idea: 0.8, prototype: 0.6, team: 0.7, relationships: 0.3, sales: 0.0 }
    }
}

fn berkus(i: Berkus) -> Answer {
    let parts = [
        ("Sound idea", i.idea),
        ("Prototype", i.prototype),
        ("Good team", i.team),
        ("Partners and first customers", i.relationships),
        ("Launch or first sales", i.sales),
    ];
    Ok(json!({
        "pre_money": parts.iter().map(|p| p.1 * i.most_each).sum::<f64>(),
        "most_possible": 5.0 * i.most_each,
        "parts": parts.iter().map(|(name, s)| json!({"name": name, "score": s, "adds": s * i.most_each})).collect::<Vec<_>>(),
    }))
}

#[derive(Serialize, Deserialize)]
struct Factor {
    name: String,
    weight: f64,
    score: f64,
}

#[derive(Serialize, Deserialize)]
struct Scorecard {
    average: f64,
    factors: Vec<Factor>,
}

impl Default for Scorecard {
    fn default() -> Self {
        let f = |name: &str, weight, score| Factor { name: name.into(), weight, score };
        Self {
            average: 3e6,
            factors: vec![
                f("Team", 0.30, 1.25),
                f("Size of the opportunity", 0.25, 1.5),
                f("Product and technology", 0.15, 1.0),
                f("Competition", 0.10, 0.75),
                f("Marketing and sales", 0.10, 0.8),
                f("Need for more money", 0.05, 1.0),
                f("Other", 0.05, 1.0),
            ],
        }
    }
}

fn scorecard(i: Scorecard) -> Answer {
    adds_to_one("weights", i.factors.iter().map(|f| f.weight).sum())?;
    let factor: f64 = i.factors.iter().map(|f| f.weight * f.score).sum();
    Ok(json!({
        "pre_money": i.average * factor,
        "factor": factor,
        "factors": i.factors.iter().map(|f| json!({"name": f.name, "weight": f.weight, "score": f.score, "adds": f.weight * f.score, "moves_value_by": i.average * f.weight * (f.score - 1.0)})).collect::<Vec<_>>(),
    }))
}

#[derive(Serialize, Deserialize)]
struct Risk {
    name: String,
    score: i32,
}

#[derive(Serialize, Deserialize)]
struct Risks {
    average: f64,
    step: f64,
    risks: Vec<Risk>,
}

impl Default for Risks {
    fn default() -> Self {
        let all = [
            ("Management", 2),
            ("Stage of the business", 0),
            ("Law and politics", 0),
            ("Production", 1),
            ("Sales and marketing", -1),
            ("Raising money", -1),
            ("Competition", -1),
            ("Technology", 1),
            ("Lawsuits", 0),
            ("Abroad", 0),
            ("Reputation", 1),
            ("Chance of a good sale", 1),
        ];
        Self {
            average: 3e6,
            step: 250_000.0,
            risks: all.into_iter().map(|(name, score)| Risk { name: name.into(), score }).collect(),
        }
    }
}

fn risks(i: Risks, notes: &mut Notes) -> Answer {
    let sum: i32 = i.risks.iter().map(|r| r.score).sum();
    let value = i.average + f64::from(sum) * i.step;
    notes.remark(value < 0.0, "The risks take off more than the usual value: nothing is left.");
    Ok(json!({
        "pre_money": value.max(0.0),
        "sum_of_scores": sum,
        "moves_value_by": f64::from(sum) * i.step,
        "risks": i.risks.iter().map(|r| json!({"name": r.name, "score": r.score, "adds": f64::from(r.score) * i.step})).collect::<Vec<_>>(),
    }))
}

// ---- who owns it -----------------------------------------------------------

#[derive(Serialize, Deserialize)]
struct Holder {
    name: String,
    shares: f64,
}

#[derive(Serialize, Deserialize)]
struct Round {
    name: String,
    investment: f64,
    pre_money: f64,
    pool: f64,
}

#[derive(Serialize, Deserialize)]
struct CapTable {
    holders: Vec<Holder>,
    pool_shares: f64,
    rounds: Vec<Round>,
}

impl Default for CapTable {
    fn default() -> Self {
        let h = |name: &str, shares| Holder { name: name.into(), shares };
        let r = |name: &str, investment, pre_money, pool| Round { name: name.into(), investment, pre_money, pool };
        Self {
            holders: vec![h("First founder", 6e6), h("Second founder", 4e6)],
            pool_shares: 0.0,
            rounds: vec![r("Seed", 2e6, 8e6, 0.1), r("Series A", 10e6, 30e6, 0.1), r("Series B", 30e6, 120e6, 0.08)],
        }
    }
}

fn cap_table(i: CapTable) -> Answer {
    let mut held: Vec<(String, f64)> = i.holders.iter().map(|h| (h.name.clone(), h.shares)).collect();
    let mut pool = i.pool_shares;
    let issued = |held: &[(String, f64)]| held.iter().map(|h| h.1).sum::<f64>();
    if issued(&held) <= 0.0 {
        return Err("The holders at the start need shares.".into());
    }
    let founders = issued(&held) / (issued(&held) + pool);
    // Every holder's shares after the start and after each round, and the pool's.
    let (mut after, mut last_price) = (vec![(held.clone(), pool)], None);
    let mut rounds = Vec::with_capacity(i.rounds.len());
    for r in &i.rounds {
        let sold = r.investment / (r.pre_money + r.investment);
        if sold + r.pool >= 1.0 {
            return Err(format!("In \"{}\" the new money and the options would take the whole company.", r.name));
        }
        let before = issued(&held) + pool;
        // All shares after the round, when old holders keep what the investor
        // and the pool leave; the pool never shrinks to fit.
        let all = (issued(&held) / (1.0 - sold - r.pool)).max(before / (1.0 - sold));
        let new = all * sold;
        let topped = (all - new - before).max(0.0);
        pool += topped;
        let price = r.pre_money / (before + topped);
        if new > 0.0 {
            held.push((r.name.clone(), new));
        }
        rounds.push(json!({
            "name": r.name, "pre_money": r.pre_money, "investment": r.investment,
            "post_money": r.pre_money + r.investment,
            "price_per_share": price, "new_shares": new, "options_added": topped, "shares_after": issued(&held) + pool,
            // What the old shares alone are valued at, once the new options are counted.
            "pre_money_without_new_options": price * before,
            "old_holders_diluted_by": 1.0 - before / (issued(&held) + pool),
        }));
        after.push((held.clone(), pool));
        last_price = Some(price);
    }
    let all = issued(&held) + pool;
    let names: Vec<&str> = held.iter().map(|h| h.0.as_str()).chain(["Free options"]).collect();
    // A line a holder, an entry a round; 0 before they came.
    let share = |k: usize, (h, p): &(Vec<(String, f64)>, f64)| {
        let s = if k == held.len() { *p } else { h.get(k).map_or(0.0, |h| h.1) };
        s / (issued(h) + p)
    };
    Ok(json!({
        "owners": names.iter().zip(held.iter().map(|h| h.1).chain([pool])).map(|(name, s)| {
            let mut row = json!({"name": name, "shares": s, "owns": s / all});
            if let Some(p) = last_price {
                row["value"] = json!(s * p);
            }
            row
        }).collect::<Vec<_>>(),
        "ownership": {
            "holders": names,
            "rounds": std::iter::once("Start").chain(i.rounds.iter().map(|r| r.name.as_str())).collect::<Vec<_>>(),
            "values": (0..names.len()).map(|k| after.iter().map(|a| share(k, a)).collect()).collect::<Vec<Vec<f64>>>(),
        },
        "rounds": rounds,
        "shares": all,
        "first_holders_own": {"then": founders, "now": held[..i.holders.len()].iter().map(|h| h.1).sum::<f64>() / all},
    }))
}

// ---- who gets what ---------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Class {
    Common,
    Preferred,
    Participating,
    Capped,
}

#[derive(Serialize, Deserialize)]
struct Claim {
    name: String,
    kind: Class,
    shares: f64,
    invested: f64,
    preference: f64,
    cap: f64,
    rank: i64,
    strike: f64,
}

#[derive(Serialize, Deserialize)]
struct Liquidation {
    proceeds: f64,
    debts: f64,
    classes: Vec<Claim>,
}

impl Default for Liquidation {
    fn default() -> Self {
        let c = |name: &str, kind, shares, invested, rank, strike| Claim {
            name: name.into(),
            kind,
            shares,
            invested,
            preference: 1.0,
            cap: 2.0,
            rank,
            strike,
        };
        Self {
            proceeds: 60e6,
            debts: 5e6,
            classes: vec![
                c("Founders", Class::Common, 8e6, 0.0, 1, 0.0),
                c("Options", Class::Common, 1e6, 0.0, 1, 0.5),
                c("Seed", Class::Preferred, 2e6, 2e6, 3, 0.0),
                c("Series A", Class::Capped, 3e6, 10e6, 2, 0.0),
                c("Series B", Class::Preferred, 4e6, 25e6, 1, 0.0),
            ],
        }
    }
}

impl Claim {
    fn first(&self) -> f64 {
        if self.kind == Class::Common {
            0.0
        } else {
            self.invested * self.preference
        }
    }

    fn limit(&self) -> f64 {
        (self.invested * self.cap).max(self.first())
    }

    /// What the class gets when a common share gets `v`, all that is due first
    /// being paid. Each preferred class picks the better of its two ways.
    fn gets(&self, v: f64) -> f64 {
        let own = self.shares * v;
        match self.kind {
            Class::Common => self.shares * (v - self.strike).max(0.0),
            Class::Preferred => own.max(self.first()),
            Class::Participating => own + self.first(),
            Class::Capped => (own + self.first()).min(self.limit()).max(own),
        }
    }

    /// The values of a common share at which the class changes its way, with
    /// what happens there.
    fn turns(&self) -> Vec<(f64, &'static str)> {
        match self.kind {
            Class::Common if self.strike > 0.0 => vec![(self.strike, "worth exercising from here")],
            Class::Preferred => vec![(self.first() / self.shares, "its shares are worth more than its money back")],
            Class::Capped => vec![
                ((self.limit() - self.first()) / self.shares, "its limit is reached"),
                (self.limit() / self.shares, "its shares are worth more than its limit"),
            ],
            _ => vec![],
        }
    }

    /// How many shares share in each further unit just above `v`.
    fn shares_in(&self, v: f64) -> f64 {
        let on = match self.kind {
            Class::Common => v >= self.strike,
            Class::Preferred => v * self.shares >= self.first(),
            Class::Participating => true,
            Class::Capped => v < (self.limit() - self.first()) / self.shares || v * self.shares >= self.limit(),
        };
        if on {
            self.shares
        } else {
            0.0
        }
    }
}

/// What each class gets, the value of a common share, and what nobody can claim.
/// The total paid only grows with the value of a common share, in straight
/// lines between the turns, so that value is found exactly by walking them.
fn share_out(classes: &[Claim], money: f64) -> (Vec<f64>, f64, f64) {
    let due: f64 = classes.iter().map(Claim::first).sum();
    if money <= due {
        let (mut left, mut paid) = (money, vec![0.0; classes.len()]);
        let mut ranks: Vec<i64> = classes.iter().map(|c| c.rank).collect();
        ranks.sort_unstable();
        ranks.dedup();
        for rank in ranks {
            let all: f64 = classes.iter().filter(|c| c.rank == rank).map(Claim::first).sum();
            let part = if all > 0.0 { (left / all).min(1.0) } else { 0.0 };
            for (p, c) in paid.iter_mut().zip(classes).filter(|(_, c)| c.rank == rank) {
                *p = c.first() * part;
            }
            left = if part < 1.0 { 0.0 } else { left - all };
        }
        return (paid, 0.0, 0.0);
    }
    let mut points: Vec<f64> =
        classes.iter().flat_map(Claim::turns).map(|t| t.0).filter(|v| v.is_finite() && *v > 0.0).collect();
    points.push(0.0);
    points.sort_by(f64::total_cmp);
    points.dedup();
    let total = |v: f64| classes.iter().map(|c| c.gets(v)).sum::<f64>();
    // The last turn that is reached; beyond it nothing changes before the money is out.
    let k = points.iter().rposition(|v| total(*v) <= money).unwrap_or(0);
    let (v, paid) = (points[k], total(points[k]));
    let shares: f64 = classes.iter().map(|c| c.shares_in(v)).sum();
    let v = if shares > 0.0 { v + (money - paid) / shares } else { v };
    let out: Vec<f64> = classes.iter().map(|c| c.gets(v)).collect();
    let left = if shares > 0.0 { 0.0 } else { money - paid };
    (out, v, left)
}

fn liquidation(i: Liquidation, notes: &mut Notes) -> Answer {
    let debts = i.debts.min(i.proceeds);
    let money = i.proceeds - debts;
    let (paid, v, left) = share_out(&i.classes, money);
    notes.remark(debts < i.debts, "The sale does not cover the debts: the holders get nothing.");
    let due: f64 = i.classes.iter().map(Claim::first).sum();
    notes.remark(
        money < due && debts == i.debts,
        "The sale does not cover all the money due first, which is paid by rank.",
    );
    notes.remark(left > 0.0, "Some of the money has nobody to claim it: no class with shares is left to take it.");
    let rows: Vec<Value> = i
        .classes
        .iter()
        .zip(&paid)
        .map(|(c, p)| {
            let own = c.shares * v;
            let way = match c.kind {
                _ if *p <= 0.0 => "nothing",
                Class::Common => "shares",
                _ if *p <= c.first() => "money back",
                Class::Participating => "money back and shares",
                Class::Capped if *p > own => {
                    if *p < c.limit() { "money back and shares" } else { "limit" }
                }
                _ => "shares",
            };
            let mut row = json!({"name": c.name, "gets": p, "takes": way, "share_of_proceeds": if i.proceeds > 0.0 { p / i.proceeds } else { 0.0 }});
            if c.shares > 0.0 {
                row["per_share"] = json!(p / c.shares);
            }
            if c.invested > 0.0 {
                row["times_its_money"] = json!(p / c.invested);
            }
            row
        })
        .collect();
    let mut turns: Vec<(f64, String)> =
        vec![(i.debts, "The debts are paid".into()), (i.debts + due, "All money due first is paid".into())];
    for c in &i.classes {
        for (v, what) in c.turns().into_iter().filter(|t| t.0.is_finite() && t.0 > 0.0) {
            turns.push((i.debts + i.classes.iter().map(|c| c.gets(v)).sum::<f64>(), format!("{}: {what}", c.name)));
        }
    }
    turns.retain(|t| t.0 > 0.0);
    turns.sort_by(|a, b| a.0.total_cmp(&b.0));
    let far = (turns.last().map_or(0.0, |t| t.0) * 1.25).max(i.proceeds * 1.5);
    let sales: Vec<(f64, Vec<f64>)> = (0..=24)
        .map(|k| far * f64::from(k) / 24.0)
        .map(|p| (p, share_out(&i.classes, (p - i.debts).max(0.0)).0))
        .collect();
    Ok(json!({
        "to_lenders": debts,
        "to_holders": money - left,
        "unclaimed": left,
        "value_of_a_common_share": v,
        "classes": rows,
        "turning_points": turns.iter().map(|(at, what)| json!({"proceeds": at, "what": what})).collect::<Vec<_>>(),
        "by_proceeds": sales.iter().map(|(p, gets)| {
            let to = |common: bool| i.classes.iter().zip(gets).filter(|(c, _)| (c.kind == Class::Common) == common).map(|(_, g)| g).sum::<f64>();
            json!({"proceeds": p, "to_lenders": p.min(i.debts), "to_preferred": to(false), "to_common": to(true)})
        }).collect::<Vec<_>>(),
        "by_class": {
            "proceeds": sales.iter().map(|s| short(s.0)).collect::<Vec<_>>(),
            "classes": i.classes.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
            "values": sales.iter().map(|s| &s.1).collect::<Vec<_>>(),
        },
    }))
}

#[cfg(test)]
mod tests {
    use super::super::run;
    use super::super::tests::{close, get, near};
    use super::*;

    #[test]
    fn the_venture_method_by_hand() {
        // Sold for 80m in 5 years at 50% a year: 1.5⁵ = 7.59375, so 3m must
        // become 22.78125m, 28.4766% of the sale. Later rounds leave 0.8·0.85 =
        // 0.68 of it: 41.877% now, a value after the money of 7.163786m.
        let v = run("vc_method", json!({})).unwrap();
        close(&v, "investor_owns_at_the_sale", 22.78125 / 80.0, 1e-12);
        close(&v, "investor_owns_now", 22.78125 / 80.0 / 0.68, 1e-12);
        close(&v, "post_money", 80e6 * 0.68 / 7.59375, 1e-6);
        // The shares sold cost what is invested, and are that part of all.
        near(get(&v, "new_shares") * get(&v, "price_per_share"), 3e6, 1e-6);
        near(get(&v, "new_shares") / (get(&v, "new_shares") + 1e6), get(&v, "investor_owns_now"), 1e-12);
        let v = run("vc_method", json!({"investment": 50e6})).unwrap();
        assert!(v["new_shares"].is_null() && v["note"].as_str().unwrap().contains("more than the whole"));
    }

    #[test]
    fn values_of_cases_and_scores_by_hand() {
        // At 0% the value is the average exit: 30 + 18 + 1.2 = 49.2m.
        let v = run("first_chicago", json!({"discount_rate": 0})).unwrap();
        close(&v, "post_money", 49.2e6, 1e-6);
        close(&run("first_chicago", json!({})).unwrap(), "post_money", 49.2e6 / 1.3_f64.powi(5), 1e-6);
        let half = json!({"cases": [{"name": "a", "probability": 0.5, "exit_value": 1, "years": 1}]});
        assert!(run("first_chicago", half).unwrap_err().contains("add up to 1"));
        // Half a million times 0.8 + 0.6 + 0.7 + 0.3 = 2.4.
        close(&run("berkus", json!({})).unwrap(), "pre_money", 1.2e6, 1e-6);
        // 0.375 + 0.375 + 0.15 + 0.075 + 0.08 + 0.05 + 0.05 = 1.155.
        close(&run("scorecard", json!({})).unwrap(), "pre_money", 3.465e6, 1e-6);
        // Scores add up to 3: 3m + 0.75m.
        close(&run("risk_factors", json!({})).unwrap(), "pre_money", 3.75e6, 1e-6);
    }

    #[test]
    fn a_cap_table_by_hand() {
        // 2m on 8m is 20%, options 10%, so ten million old shares are 70%.
        let v = run("cap_table", json!({})).unwrap();
        let r = &v["rounds"][0];
        close(r, "shares_after", 10e6 / 0.7, 1e-6);
        close(r, "price_per_share", 10e6 / (10e6 / 0.7), 1e-12);
        // By holder (two founders, three rounds, the options) and by round.
        let owns = |holder: usize, round: usize| v["ownership"]["values"][holder][round].as_f64().unwrap();
        near(owns(2, 1), 0.2, 1e-12);
        near(owns(5, 1), 0.1, 1e-12);
        near(owns(0, 1), 0.42, 1e-12);
        for round in 0..4 {
            near((0..6).map(|h| owns(h, round)).sum(), 1.0, 1e-12);
        }
        for r in v["rounds"].as_array().unwrap() {
            // All shares are worth the value after the money.
            near(get(r, "shares_after") * get(r, "price_per_share"), get(r, "post_money"), 1e-5);
            near(get(r, "new_shares") * get(r, "price_per_share"), get(r, "investment"), 1e-6);
        }
        near(v["owners"].as_array().unwrap().iter().map(|x| get(x, "value")).sum(), 150e6, 1e-5);
        // A pool already large enough is left alone.
        let v = run(
            "cap_table",
            json!({"pool_shares": 5e6, "rounds": [{"name": "A", "investment": 1e6, "pre_money": 3e6, "pool": 0.05}]}),
        )
        .unwrap();
        close(&v["rounds"][0], "options_added", 0.0, 1e-6);
        close(&v["rounds"][0], "shares_after", 20e6, 1e-6);
        assert!(run("cap_table", json!({"rounds": [{"name": "A", "investment": 1e6, "pre_money": 1e6, "pool": 0.5}]}))
            .is_err());
        assert!(run("cap_table", json!({"rounds": [{"name": "A", "investment": 1e6}]}))
            .unwrap_err()
            .contains("missing"));
    }

    fn sale(proceeds: f64, kind: &str) -> Value {
        run(
            "liquidation",
            json!({"proceeds": proceeds, "debts": 0, "classes": [
                {"name": "Common", "kind": "common", "shares": 4},
                {"name": "A", "kind": kind, "shares": 1, "invested": 5, "cap": 2},
            ]}),
        )
        .unwrap()
    }

    #[test]
    fn a_sale_shared_out_by_hand() {
        // A holds 1 of 5 shares and put in 5.
        let a = |p: f64, kind: &str| get(&sale(p, kind)["classes"][1], "gets");
        // Money back or a fifth: they meet at 25.
        for (p, gets) in [(3.0, 3.0), (20.0, 5.0), (25.0, 5.0), (30.0, 6.0)] {
            near(a(p, "preferred"), gets, 1e-12);
        }
        // Money back and a fifth of the rest.
        for (p, gets) in [(20.0, 8.0), (30.0, 10.0), (60.0, 16.0)] {
            near(a(p, "participating"), gets, 1e-12);
        }
        // The same up to 10, until a fifth of all is more: at 50.
        for (p, gets) in [(20.0, 8.0), (30.0, 10.0), (40.0, 10.0), (50.0, 10.0), (60.0, 12.0)] {
            near(a(p, "capped"), gets, 1e-12);
        }
        assert_eq!(sale(40.0, "capped")["classes"][1]["takes"], "limit");
        assert_eq!(sale(20.0, "preferred")["classes"][1]["takes"], "money back");
    }

    #[test]
    fn a_sale_pays_out_what_comes_in() {
        for p in [0.0, 3e6, 5e6, 20e6, 31e6, 45e6, 60e6, 90e6, 200e6, 1e9] {
            let v = run("liquidation", json!({"proceeds": p})).unwrap();
            let c = v["classes"].as_array().unwrap();
            near(c.iter().map(|x| get(x, "gets")).sum::<f64>() + get(&v, "to_lenders"), p, 1e-5);
            // No preferred class would have done better the other way.
            let share = get(&v, "value_of_a_common_share");
            for (k, shares, first) in [(2, 2e6, 2e6), (4, 4e6, 25e6)] {
                let due = if share > 0.0 { first } else { 0.0 };
                assert!(get(&c[k], "gets") >= f64::max(due, shares * share) - 1e-6);
            }
        }
        // Too little for all: 20m less 5m of debts goes to the first rank.
        let v = run("liquidation", json!({"proceeds": 20e6})).unwrap();
        close(&v["classes"][4], "gets", 15e6, 1e-6);
        close(&v["classes"][3], "gets", 0.0, 0.0);
        // Same rank: in proportion to what is due.
        let c = |n: &str, x: f64| json!({"name": n, "kind": "preferred", "shares": 1, "invested": x});
        let v = run("liquidation", json!({"proceeds": 6, "debts": 0, "classes": [c("a", 10.0), c("b", 5.0)]})).unwrap();
        close(&v["classes"][0], "gets", 4.0, 1e-12);
        close(&v["classes"][1], "gets", 2.0, 1e-12);
    }
}
