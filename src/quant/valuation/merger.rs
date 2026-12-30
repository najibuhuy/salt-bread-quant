//! One company buying another: what it does to earnings a share, who brings
//! what, how the price is protected until the day, and payments that depend on
//! what comes later.

use super::super::math::{quantile, Rng};
use super::tool::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const FIGURES: &[Field] = &[
    text("name", "Figure"),
    money("buyer", "Buyer"),
    money("target", "Target"),
    choice(
        "of",
        "Belongs to",
        &[
            ("enterprise", "Lenders and shareholders (sales, EBITDA)"),
            ("equity", "Shareholders (net income, book value)"),
        ],
    ),
];

const MILESTONES: &[Field] = &[
    text("name", "Milestone"),
    amount("payment", "Payment"),
    rate("probability", "Chance", 0.0, 1.0),
    number("year", "Paid after, years", 0.0, 50.0),
];

const PRICES: &[Field] = &[text("name", "Compared with"), price("price", "Share price")];

const EVENT: &[&str] = &["event"];
const PROTECTION: &[&str] = &["price_protection"];

pub const TOOLS: &[Tool] = &[
    Tool {
        name: "merger",
        label: "Merger: earnings a share and value",
        group: "Deals",
        about: "Puts two companies together, paid in cash, new debt and new shares, and shows whether the buyer earns more or less a share and who gains.",
        source: "Rosenbaum and Pearl, Investment Banking (accretion and dilution); Bruner, Applied Mergers and Acquisitions (split of the gains)",
        fields: &[
            price("buyer_price", "Buyer's share price"),
            count("buyer_shares", "Buyer's shares"),
            money("buyer_net_income", "Buyer's net income, last year"),
            price("target_price", "Target's share price"),
            count("target_shares", "Target's shares"),
            money("target_net_income", "Target's net income, last year"),
            rate("premium", "Premium offered", -0.9, 10.0),
            rate("cash_share", "Paid from cash", 0.0, 1.0),
            rate("debt_share", "Paid from new debt (the rest is in new shares)", 0.0, 1.0),
            rate("cash_yield", "Interest lost on that cash", 0.0, 0.5),
            rate("debt_rate", "Interest rate on the new debt", 0.0, 0.5),
            rate("tax", "Tax rate", 0.0, 0.9),
            amount("fees", "Fees of the deal, from cash"),
            money("target_book_value", "Target's book value"),
            amount("write_up", "Patents, brands and the like found in it"),
            whole("write_up_years", "Years over which they are written off", 1.0, 50.0),
            rate("buyer_growth", "Growth of the buyer's profit", -0.99, 5.0),
            rate("target_growth", "Growth of the target's profit", -0.99, 5.0),
            whole("years", "Years shown", 1.0, 20.0),
            money("synergies", "Yearly savings once complete, before tax").about("What the two together save or earn more than apart, known as synergies."),
            rates("phase_in", "Part of them reached, by year (the last carries on)", 0.0, 1.0),
            amounts("integration_costs", "One-off costs, by year").entries(0, 20),
            rate("discount_rate", "Discount rate for the savings", 0.001, 1.0),
        ],
        outputs: || {
            const ITEMS: &[(&str, &str, &str)] = &[("item", "Item", "text"), ("amount", "Amount", "money")];
            vec![
                out::table("years", "Earnings a share, year by year", &[
                    ("year", "Year", "integer"), ("eps_alone", "Buyer alone, a share", "money"),
                    ("eps_together", "Together, a share", "money"), ("change", "Change", "money"),
                    ("change_share", "Change in percent", "rate"),
                    ("eps_together_adjusted", "Together, without one-off costs", "money"),
                    ("synergies_to_break_even", "Savings needed to lose nothing", "money"),
                    ("buyer_net_income", "Buyer's profit", "money"), ("target_net_income", "Target's profit", "money"),
                    ("synergies", "Savings", "money"), ("integration_costs", "One-off costs", "money"),
                    ("interest_lost_on_cash", "Interest lost on cash", "money"),
                    ("interest_on_new_debt", "Interest on new debt", "money"), ("written_off", "Written off", "money"),
                    ("tax_on_these", "Tax on these", "money"),
                    ("joint_net_income", "Profit together", "money"), ("shares", "Shares", "number"),
                ]),
                out::lines("years", "Earnings a share, alone and together", ("year", "integer"), &[("eps_alone", "Buyer alone", "money"), ("eps_together", "Together", "money"), ("eps_together_adjusted", "Together, without one-off costs", "money")]),
                out::told("value.gain_of_buyer_holders", "Gain of the buyer's owners", "money", "Their part of both companies and the savings, less what is paid, against what they had."),
                out::told("value.gain_of_target_holders", "Gain of the target's owners", "money", "What they get, in money and in shares of both companies, against what they had."),
                out::told("value.savings_today", "All savings, worth today", "money", "After tax and one-off costs; the last year's savings are taken to go on for good."),
                out::one("value.of_which_after_the_years_shown", "Of which after the years shown", "money"),
                out::one("value.premium_paid", "Paid above the market price", "money"),
                out::one("value.fees", "Fees", "money"),
                out::one("offer.price_per_share", "Offer for one share", "money"),
                out::one("offer.premium", "Premium", "rate"),
                out::one("offer.price_of_all_shares", "Price of all shares", "money"),
                out::one("offer.cash_per_share", "Of the offer, in money for one share", "money"),
                out::told("offer.exchange_ratio", "And in shares of the buyer", "number", "The exchange ratio: how many of the buyer's shares each share of the target gets."),
                out::one("offer.exchange_ratio_all_in_shares", "The same, were it all in shares", "number"),
                out::one("offer.part_in_shares", "Part paid in shares", "rate"),
                out::one("offer.new_shares", "New shares", "number"),
                out::one("offer.owned_by_buyer", "Held by the buyer's owners afterwards", "rate"),
                out::one("offer.owned_by_target", "Held by the target's owners afterwards", "rate"),
                out::told("offer.buyer_price_to_earnings", "Buyer's price to earnings", "number", "Paid in shares, a deal lifts earnings a share when this is above the one paid."),
                out::one("offer.paid_price_to_earnings", "Price to earnings paid", "number"),
                out::table("uses", "What the money is spent on", ITEMS),
                out::table("sources", "Where it comes from", ITEMS),
                out::told("goodwill.goodwill", "Goodwill", "money", "What is paid above all that can be found in the target's books."),
                out::one("goodwill.price", "Price paid", "money"),
                out::one("goodwill.book_value", "Less: book value", "money"),
                out::one("goodwill.write_up", "Less: patents, brands and the like", "money"),
                out::one("goodwill.deferred_tax", "Plus: tax put off on them", "money"),
            ]
        },
        defaults: || json!(Merger::default()),
        run: |v, n| merger(parse(v)?, n),
    },
    Tool {
        name: "contribution",
        label: "Contribution analysis",
        group: "Deals",
        about: "Compares what each company brings to the merged one with the share of it that its owners would hold.",
        source: "Rosenbaum and Pearl, Investment Banking; sales and EBITDA valued at the joint multiple, less each company's own debt",
        fields: &[
            table("figures", "Figures", 1, 50, FIGURES),
            price("buyer_price", "Buyer's share price"),
            positive("buyer_shares", "Buyer's shares"),
            money("buyer_net_debt", "Buyer's net debt"),
            price("target_price", "Target's share price"),
            positive("target_shares", "Target's shares"),
            money("target_net_debt", "Target's net debt"),
            number("exchange_ratio", "Buyer's shares offered for one of the target's", 0.0, 1e6),
        ],
        outputs: || {
            vec![
                out::told("offered.target_holds", "The target's owners would hold", "rate", "Their part of the joint company at the exchange ratio offered."),
                out::one("at_market_prices.target_holds", "At market prices they would hold", "rate"),
                out::one("premium_offered", "Premium offered", "rate"),
                out::table("figures", "What each brings", &[
                    ("name", "Figure", "text"), ("buyer", "Buyer", "money"), ("target", "Target", "money"),
                    ("target_brings", "The target brings", "rate"),
                    ("target_should_hold", "So its owners should hold", "rate"),
                    ("exchange_ratio", "At an exchange ratio of", "number"),
                ]),
                out::bars("figures", "Share the target's owners should hold", "name", "target_should_hold", "rate"),
                out::one("offered.exchange_ratio", "Exchange ratio offered", "number"),
                out::one("offered.new_shares", "New shares", "number"),
                out::one("at_market_prices.exchange_ratio", "Exchange ratio at market prices", "number"),
            ]
        },
        defaults: || json!(Contribution::default()),
        run: |v, n| contribution(parse(v)?, n),
    },
    Tool {
        name: "collar",
        label: "Collar on a share offer",
        group: "Deals",
        about: "Shows what the target's owners get at each price of the buyer's share on closing day, when the offer holds either its value or its number of shares within a band.",
        source: "Officer (2004), Collars and renegotiation in mergers and acquisitions; its worth today as options, by Black and Scholes (1973)",
        fields: &[
            choice("kind", "Within the band it holds", &[("fixed_value", "The value"), ("fixed_exchange", "The number of shares")]),
            price("offer", "Offer for one target share, at signing"),
            price("buyer_price", "Buyer's share price at signing"),
            price("low", "Bottom of the band"),
            price("high", "Top of the band"),
            count("buyer_shares", "Buyer's shares"),
            count("target_shares", "Target's shares"),
            rate("volatility", "Volatility of the buyer's share", 0.0, 5.0),
            rate("rate", "Risk-free rate", -0.05, 0.5),
            number("years", "Years until closing", 0.0, 5.0),
        ],
        outputs: || {
            vec![
                out::told("worth_today", "Offer for one share, worth today", "money", "What the target's owner holds at signing, the band counted as options."),
                out::told("worth_of_the_collar", "Worth of the band", "money", "That, less what the same number of shares would be worth without a band."),
                out::lines("by_price", "What a share of the target gets, by the buyer's price on closing day", ("buyer_price", "money"), &[("value_per_target_share", "Value", "money")]),
                out::lines("by_price", "Buyer's shares for one of the target's", ("buyer_price", "money"), &[("exchange_ratio", "Exchange ratio", "number")]),
                out::one("exchange_ratio_at_signing", "Exchange ratio at signing", "number"),
                out::one("exchange_ratio_at_the_bottom", "At the bottom of the band", "number"),
                out::one("exchange_ratio_at_the_top", "At the top of the band", "number"),
                out::table("by_price", "The same as a table", &[
                    ("buyer_price", "Buyer's price", "money"), ("exchange_ratio", "Exchange ratio", "number"),
                    ("value_per_target_share", "Value for one share", "money"),
                    ("new_shares", "New shares", "number"), ("target_holds", "The target's owners hold", "rate"),
                ]),
                out::steps(),
            ]
        },
        defaults: || json!(Collar::default()),
        run: |v, n| collar(parse(v)?, n),
    },
    Tool {
        name: "earnout",
        label: "Earn-out by milestones",
        group: "Deals",
        about: "Values later payments that depend on milestones: each by its chance, discounted to today.",
        source: "Scenario method of The Appraisal Foundation, Valuation of Contingent Consideration (2019)",
        fields: &[
            amount("upfront", "Paid at once"),
            table("milestones", "Milestones", 1, 50, MILESTONES),
            flag("chained", "Each needs the one before it"),
            rate("discount_rate", "Discount rate", -0.5, 2.0),
        ],
        outputs: || {
            vec![
                out::told("earnout_today", "Later payments, worth today", "money", "Each by its chance, discounted."),
                out::one("price_today", "Whole price, worth today", "money"),
                out::one("expected_payments", "Expected to be paid", "money"),
                out::one("most_payable", "Most that can be paid later", "money"),
                out::one("highest_price", "Highest price in all", "money"),
                out::table("milestones", "Milestones", &[
                    ("name", "Milestone", "text"), ("year", "Year", "number"), ("payment", "Payment", "money"),
                    ("chance", "Chance", "rate"), ("expected", "Expected", "money"),
                    ("discount_factor", "Discount factor", "number"), ("present_value", "Worth today", "money"),
                ]),
            ]
        },
        defaults: || json!(Earnout::default()),
        run: |v, n| earnout(parse(v)?, n),
    },
    Tool {
        name: "earnout_monte_carlo",
        label: "Earn-out on a target figure, simulated",
        group: "Deals",
        about: "Lets sales or profit wander for some years, thousands of times, and values the payments due when the figure passes its target.",
        source: "Option pricing method of The Appraisal Foundation, Valuation of Contingent Consideration (2019); lognormal growth",
        fields: &[
            price("metric", "Sales or profit, last year"),
            rate("growth", "Expected growth", -0.9, 5.0),
            rate("volatility", "Volatility of the figure", 0.0, 3.0),
            rate("risk_premium", "Growth taken off for its risk", 0.0, 1.0).about("A buyer pays less for growth that may not come: often the figure's own beta times the premium of shares."),
            YEARS.called("Years of the earn-out"),
            amounts("targets", "Target, by year (the last carries on)"),
            choice("pays", "Pays", &[("fixed", "A fixed sum when the target is reached"), ("share", "A share of what is above the target")]),
            amount("payment", "Fixed sum a year").when("pays", &["fixed"]),
            rate("share", "Share of what is above", 0.0, 10.0).when("pays", &["share"]),
            amount("cap", "Most paid in all").optional(),
            rate("discount_rate", "Discount rate of the payments", -0.5, 2.0),
            RUNS,
            SEED,
        ],
        outputs: || {
            let mut all = vec![
                out::told("earnout_today", "Later payments, worth today", "money", "The average over all runs."),
                out::one("chance_of_nothing", "Chance that nothing is paid", "rate"),
                out::table("years", "Year by year", &[
                    ("year", "Year", "integer"), ("target", "Target", "money"),
                    ("chance_reached", "Chance to reach it", "rate"), ("expected_payment", "Expected payment", "money"),
                    ("discount_factor", "Discount factor", "number"), ("present_value", "Worth today", "money"),
                ]),
            ];
            all.extend(out::simulated("spread", "Worth today", "money"));
            all.push(out::one("payments_cut_by_the_cap", "Payments cut by the most that is paid", "integer"));
            all.push(out::one("simulations", "Runs", "integer"));
            all
        },
        defaults: || json!(Wandering::default()),
        run: |v, n| wandering(parse(v)?, n),
    },
    Tool {
        name: "cvr",
        label: "Contingent value right",
        group: "Deals",
        about: "Values a right given with the offer that pays later: on an event such as a drug's approval, or to make up for a fall in the buyer's share.",
        source: "Event: chance times payment, discounted. Price protection: a put, less a put at the floor, by Black and Scholes (1973)",
        fields: &[
            choice("kind", "It pays", &[("event", "If something happens"), ("price_protection", "If the share falls below a price")]),
            number("years", "Paid after, years", 0.0, 50.0),
            amount("payment", "Payment").when("kind", EVENT),
            rate("probability", "Chance", 0.0, 1.0).when("kind", EVENT),
            rate("discount_rate", "Discount rate", -0.5, 2.0).when("kind", EVENT),
            amount("market_price", "Price of the right in the market").optional().when("kind", EVENT),
            price("share_price", "Share price today").when("kind", PROTECTION),
            amount("guaranteed", "Price guaranteed").when("kind", PROTECTION),
            amount("floor", "No more is made up below this price").when("kind", PROTECTION),
            rate("volatility", "Volatility of the share", 0.0, 5.0).when("kind", PROTECTION),
            rate("rate", "Risk-free rate", -0.05, 0.5).when("kind", PROTECTION),
            rate("credit_spread", "Extra yield on the buyer's debt", 0.0, 1.0).when("kind", PROTECTION),
        ],
        outputs: || {
            vec![
                out::one("value", "Value of the right", "money"),
                out::told("chance_in_the_market_price", "Chance the market price stands for", "rate", "The chance at which the right would be worth just its market price."),
                out::one("share_and_right", "Share and right together", "money"),
                out::one("most_paid", "Most it can pay", "money"),
                out::lines("by_price", "By the share's price on the day it pays", ("share_price", "money"), &[("pays", "The right pays", "money"), ("together", "Share and right", "money")]),
                out::steps(),
            ]
        },
        defaults: || json!(Right::default()),
        run: |v, n| right(parse(v)?, n),
    },
    Tool {
        name: "premium_analysis",
        label: "Premium analysis",
        group: "Deals",
        about: "Compares the offer with the target's earlier share prices, and its premium with those of past deals.",
        source: "Rosenbaum and Pearl, Investment Banking (premiums paid)",
        fields: &[
            price("offer", "Offer for one share"),
            table("prices", "Share prices, the one before any rumour first", 1, 50, PRICES),
            rates("past_premiums", "Premiums of past deals", -0.99, 10.0).entries(0, 200),
            count("shares", "Target's shares, diluted"),
            money("net_debt", "Target's net debt"),
            money("ebitda", "Target's EBITDA"),
            money("net_income", "Target's net income"),
        ],
        outputs: || {
            vec![
                out::told("premium", "Premium", "rate", "The offer over the first price in the list."),
                out::told("higher_than_this_share_of_past_deals", "Higher than this part of past deals", "rate", "How many of the past premiums were lower."),
                out::one("paid_over_the_market", "Paid above the market, in all", "money"),
                out::table("prices", "Against earlier prices", &[("name", "Compared with", "text"), ("price", "Price", "money"), ("premium", "Premium", "rate")]),
                out::one("past_premiums.median", "Middle premium of past deals", "rate"),
                out::one("past_premiums.low", "Lowest", "rate"),
                out::one("past_premiums.high", "Highest", "rate"),
                out::table("offers_at_past_premiums", "Offer at the premiums of past deals", &[("case", "Premium", "text"), ("premium", "Over the price", "rate"), ("offer", "Offer", "money")]),
                out::one("equity_value", "Price of all shares", "money"),
                out::one("enterprise_value", "The same with the debt", "money"),
                out::one("ev_to_ebitda", "That, in years of EBITDA", "number"),
                out::one("price_to_earnings", "Price to earnings paid", "number"),
            ]
        },
        defaults: || json!(Premium::default()),
        run: |v, n| premium(parse(v)?, n),
    },
];

// ---- accretion and dilution ------------------------------------------------

#[derive(Serialize, Deserialize)]
struct Merger {
    buyer_price: f64,
    buyer_shares: f64,
    buyer_net_income: f64,
    target_price: f64,
    target_shares: f64,
    target_net_income: f64,
    premium: f64,
    cash_share: f64,
    debt_share: f64,
    cash_yield: f64,
    debt_rate: f64,
    tax: f64,
    fees: f64,
    target_book_value: f64,
    write_up: f64,
    write_up_years: usize,
    buyer_growth: f64,
    target_growth: f64,
    years: usize,
    synergies: f64,
    phase_in: Vec<f64>,
    integration_costs: Vec<f64>,
    discount_rate: f64,
}

impl Default for Merger {
    fn default() -> Self {
        Self {
            buyer_price: 50.0,
            buyer_shares: 200.0,
            buyer_net_income: 500.0,
            target_price: 20.0,
            target_shares: 100.0,
            target_net_income: 120.0,
            premium: 0.3,
            cash_share: 0.2,
            debt_share: 0.3,
            cash_yield: 0.03,
            debt_rate: 0.06,
            tax: 0.25,
            fees: 40.0,
            target_book_value: 900.0,
            write_up: 500.0,
            write_up_years: 10,
            buyer_growth: 0.06,
            target_growth: 0.08,
            years: 3,
            synergies: 100.0,
            phase_in: vec![0.4, 0.75, 1.0],
            integration_costs: vec![60.0, 30.0],
            discount_rate: 0.1,
        }
    }
}

fn merger(i: Merger, notes: &mut Notes) -> Answer {
    let in_shares = 1.0 - i.cash_share - i.debt_share;
    if in_shares < -1e-9 {
        return Err("The parts paid from cash and from new debt add up to more than the whole price.".into());
    }
    let in_shares = in_shares.max(0.0);
    let offer = i.target_price * (1.0 + i.premium);
    let paid = offer * i.target_shares;
    let (cash, debt, stock) = (paid * i.cash_share, paid * i.debt_share, paid * in_shares);
    let new = stock / i.buyer_price;
    let shares = i.buyer_shares + new;
    let theirs = if shares > 0.0 { new / shares } else { f64::NAN };
    notes.when(i.buyer_shares == 0.0, "Without shares the buyer has no earnings a share to compare.");
    let after = 1.0 - i.tax;
    let written = |t: usize| if t < i.write_up_years { i.write_up / i.write_up_years as f64 } else { 0.0 };
    let lost = (cash + i.fees) * i.cash_yield;
    let interest = debt * i.debt_rate;

    let mut years = Vec::with_capacity(i.years);
    let (mut buyer, mut target, mut factor, mut savings) = (i.buyer_net_income, i.target_net_income, 1.0, 0.0);
    for t in 0..i.years {
        buyer *= 1.0 + i.buyer_growth;
        target *= 1.0 + i.target_growth;
        factor /= 1.0 + i.discount_rate;
        let saved = i.synergies * at(&i.phase_in, t);
        let one_off = i.integration_costs.get(t).copied().unwrap_or(0.0);
        savings += (saved - one_off) * after * factor;
        // Without what will not come again or costs no cash. The fees of the
        // deal are a cost of the day it closes and in no year's earnings here.
        let lasting = buyer + target + (saved - lost - interest) * after;
        let joint = lasting - (one_off + written(t)) * after;
        let (alone, together) = (buyer / i.buyer_shares, joint / shares);
        years.push(json!({
            "year": t + 1, "buyer_net_income": buyer, "target_net_income": target, "synergies": saved,
            "integration_costs": one_off,
            "interest_lost_on_cash": lost, "interest_on_new_debt": interest, "written_off": written(t),
            "tax_on_these": -(saved - one_off - lost - interest - written(t)) * i.tax,
            "joint_net_income": joint, "shares": shares, "eps_alone": alone, "eps_together": together,
            "change": together - alone,
            "change_share": if alone > 0.0 { Some(together / alone - 1.0) } else { None },
            "eps_together_adjusted": lasting / shares,
            "synergies_to_break_even": (alone * shares - joint) / after + saved,
        }));
        notes.when(
            i.buyer_shares > 0.0 && alone <= 0.0,
            "The buyer makes no profit, so a change of its earnings a share in percent means nothing.",
        );
    }
    // The last year's savings go on for ever, without growing.
    let lasting = i.synergies * at(&i.phase_in, i.years - 1) * after / i.discount_rate * factor;
    let savings = savings + lasting;

    let (alone_buyer, alone_target) = (i.buyer_price * i.buyer_shares, i.target_price * i.target_shares);
    let joint = alone_buyer + alone_target + savings - cash - debt - i.fees;
    let to_target = cash + debt + theirs * joint - alone_target;
    let to_buyer = (1.0 - theirs) * joint - alone_buyer;
    let goodwill = paid - i.target_book_value - i.write_up * (1.0 - i.tax);
    notes.remark(
        goodwill < 0.0,
        "The price is below what the target's assets are worth: a gain on a bargain, not goodwill.",
    );
    let earns = |price: f64, profit: f64| (profit > 0.0).then(|| price / profit);
    notes.when(
        i.target_net_income <= 0.0 || i.buyer_net_income <= 0.0,
        "A company without profit has no price-earnings ratio.",
    );
    Ok(json!({
        "offer": {
            "price_per_share": offer, "premium": i.premium, "price_of_all_shares": paid,
            "exchange_ratio": offer * in_shares / i.buyer_price, "exchange_ratio_all_in_shares": offer / i.buyer_price,
            "cash_per_share": offer * (1.0 - in_shares),
            "part_in_shares": in_shares, "new_shares": new, "owned_by_buyer": 1.0 - theirs, "owned_by_target": theirs,
            "buyer_price_to_earnings": earns(alone_buyer, i.buyer_net_income),
            "paid_price_to_earnings": earns(paid, i.target_net_income),
        },
        "uses": [{"item": "Target's shares", "amount": paid}, {"item": "Fees", "amount": i.fees}],
        "sources": [{"item": "Cash", "amount": cash + i.fees}, {"item": "New debt", "amount": debt}, {"item": "New shares", "amount": stock}],
        "goodwill": {
            "price": paid, "book_value": i.target_book_value, "write_up": i.write_up,
            "deferred_tax": i.write_up * i.tax, "goodwill": goodwill,
        },
        "years": years,
        "value": {
            "premium_paid": paid - alone_target, "savings_today": savings, "of_which_after_the_years_shown": lasting,
            "fees": i.fees,
            "gain_of_target_holders": to_target, "gain_of_buyer_holders": to_buyer,
        },
    }))
}

// ---- contribution ----------------------------------------------------------

#[derive(Serialize, Deserialize)]
struct Figure {
    name: String,
    buyer: f64,
    target: f64,
    of: String,
}

#[derive(Serialize, Deserialize)]
struct Contribution {
    figures: Vec<Figure>,
    buyer_price: f64,
    buyer_shares: f64,
    buyer_net_debt: f64,
    target_price: f64,
    target_shares: f64,
    target_net_debt: f64,
    exchange_ratio: f64,
}

impl Default for Contribution {
    fn default() -> Self {
        let f = |name: &str, buyer, target, of: &str| Figure { name: name.into(), buyer, target, of: of.into() };
        Self {
            figures: vec![
                f("Revenue", 5_000.0, 1_500.0, "enterprise"),
                f("EBITDA", 1_000.0, 260.0, "enterprise"),
                f("Net income", 500.0, 120.0, "equity"),
            ],
            buyer_price: 50.0,
            buyer_shares: 200.0,
            buyer_net_debt: 1_500.0,
            target_price: 20.0,
            target_shares: 100.0,
            target_net_debt: 400.0,
            exchange_ratio: 0.52,
        }
    }
}

fn contribution(i: Contribution, notes: &mut Notes) -> Answer {
    let (a, b) = (i.buyer_price * i.buyer_shares, i.target_price * i.target_shares);
    let enterprise = a + b + i.buyer_net_debt + i.target_net_debt;
    // A share of the joint company held, as shares of the buyer for one of the target.
    let ratio = |held: f64| (held > 0.0 && held < 1.0).then(|| i.buyer_shares * held / (1.0 - held) / i.target_shares);
    let rows: Vec<Value> = i
        .figures
        .iter()
        .map(|f| {
            let all = f.buyer + f.target;
            let brought = if all > 0.0 { f.target / all } else { f64::NAN };
            // Lenders have a claim on sales and EBITDA: each figure is valued at
            // the joint multiple, and each company's own debt taken off.
            let held = if f.of == "equity" {
                brought
            } else {
                (brought * enterprise - i.target_net_debt) / (enterprise - i.buyer_net_debt - i.target_net_debt)
            };
            let fair = ratio(held);
            notes.when(all <= 0.0, "A joint figure that is not above 0 cannot be shared out.");
            notes.when(all > 0.0 && fair.is_none(), "Where one company would bring all or less than nothing, no exchange ratio fits.");
            json!({"name": f.name, "buyer": f.buyer, "target": f.target, "target_brings": brought, "target_should_hold": held, "exchange_ratio": fair})
        })
        .collect();
    let new = i.exchange_ratio * i.target_shares;
    Ok(json!({
        "figures": rows,
        "offered": {"exchange_ratio": i.exchange_ratio, "new_shares": new, "target_holds": new / (i.buyer_shares + new)},
        "at_market_prices": {"exchange_ratio": i.target_price / i.buyer_price, "target_holds": b / (a + b)},
        "premium_offered": i.exchange_ratio * i.buyer_price / i.target_price - 1.0,
    }))
}

// ---- collars ---------------------------------------------------------------

#[derive(Serialize, Deserialize)]
struct Collar {
    kind: String,
    offer: f64,
    buyer_price: f64,
    low: f64,
    high: f64,
    buyer_shares: f64,
    target_shares: f64,
    volatility: f64,
    rate: f64,
    years: f64,
}

impl Default for Collar {
    fn default() -> Self {
        Self {
            kind: "fixed_value".into(),
            offer: 26.0,
            buyer_price: 50.0,
            low: 45.0,
            high: 55.0,
            buyer_shares: 200.0,
            target_shares: 100.0,
            volatility: 0.3,
            rate: 0.04,
            years: 0.5,
        }
    }
}

fn collar(i: Collar, notes: &mut Notes) -> Answer {
    if i.low > i.high {
        return Err("The bottom of the band is above its top.".into());
    }
    notes.remark(i.buyer_price < i.low || i.buyer_price > i.high, "The buyer's price at signing is outside the band.");
    let agreed = i.offer / i.buyer_price;
    let fixed_value = i.kind == "fixed_value";
    // Buyer's shares for one of the target's, at the price on closing day.
    let ratio =
        |p: f64| if fixed_value { i.offer / p.clamp(i.low, i.high) } else { agreed * p.clamp(i.low, i.high) / p };
    let mut prices: Vec<f64> = (0..=20)
        .map(|k| i.low * 0.6 + (i.high * 1.4 - i.low * 0.6) * f64::from(k) / 20.0)
        .chain([i.low, i.buyer_price, i.high])
        .collect();
    prices.sort_by(f64::total_cmp);
    prices.dedup();
    let by_price: Vec<Value> = prices
        .iter()
        .map(|&p| {
            let new = ratio(p) * i.target_shares;
            json!({
                "buyer_price": p, "exchange_ratio": ratio(p), "value_per_target_share": ratio(p) * p, "new_shares": new,
                "target_holds": if i.buyer_shares + new > 0.0 { new / (i.buyer_shares + new) } else { 0.0 },
            })
        })
        .collect();
    let o = |call, strike| option(call, i.buyer_price, strike, i.years, i.rate, i.volatility);
    let today = if fixed_value {
        i.offer / i.low * (i.buyer_price - o(true, i.low)) + i.offer / i.high * o(true, i.high)
    } else {
        agreed * (i.buyer_price + o(false, i.low) - o(true, i.high))
    };
    Ok(json!({
        "exchange_ratio_at_signing": agreed,
        "exchange_ratio_at_the_bottom": ratio(i.low),
        "exchange_ratio_at_the_top": ratio(i.high),
        "by_price": by_price,
        "worth_today": today,
        "worth_of_the_collar": today - i.offer,
        "steps": [
            if fixed_value {
                step("Worth today", "offer / bottom × (share − call at the bottom) + offer / top × call at the top", today)
            } else {
                step("Worth today", "ratio × (share + put at the bottom − call at the top)", today)
            },
            step("Worth of the collar", "that, less the same shares without a band", today - i.offer),
        ],
    }))
}

// ---- payments that depend --------------------------------------------------

#[derive(Serialize, Deserialize)]
struct Milestone {
    name: String,
    payment: f64,
    probability: f64,
    year: f64,
}

#[derive(Serialize, Deserialize)]
struct Earnout {
    upfront: f64,
    milestones: Vec<Milestone>,
    chained: bool,
    discount_rate: f64,
}

impl Default for Earnout {
    fn default() -> Self {
        let m = |name: &str, payment, probability, year| Milestone { name: name.into(), payment, probability, year };
        Self {
            upfront: 200.0,
            milestones: vec![
                m("Product launched", 40.0, 0.7, 1.0),
                m("Sales of 100", 60.0, 0.5, 2.0),
                m("Sales of 200", 100.0, 0.25, 4.0),
            ],
            chained: false,
            discount_rate: 0.1,
        }
    }
}

fn earnout(i: Earnout, _: &mut Notes) -> Answer {
    let (mut chance, mut expected, mut today) = (1.0, 0.0, 0.0);
    let mut rows = Vec::with_capacity(i.milestones.len());
    for m in &i.milestones {
        chance = if i.chained { chance * m.probability } else { m.probability };
        let factor = (1.0 + i.discount_rate).powf(-m.year);
        expected += m.payment * chance;
        today += m.payment * chance * factor;
        rows.push(json!({
            "name": m.name, "year": m.year, "payment": m.payment, "chance": chance, "expected": m.payment * chance,
            "discount_factor": factor, "present_value": m.payment * chance * factor,
        }));
    }
    let most: f64 = i.milestones.iter().map(|m| m.payment).sum();
    Ok(json!({
        "earnout_today": today, "expected_payments": expected, "most_payable": most, "milestones": rows,
        "price_today": i.upfront + today, "highest_price": i.upfront + most,
    }))
}

#[derive(Serialize, Deserialize)]
struct Wandering {
    metric: f64,
    growth: f64,
    volatility: f64,
    risk_premium: f64,
    years: usize,
    targets: Vec<f64>,
    pays: String,
    payment: f64,
    share: f64,
    cap: Option<f64>,
    discount_rate: f64,
    simulations: usize,
    seed: u64,
}

impl Default for Wandering {
    fn default() -> Self {
        Self {
            metric: 100.0,
            growth: 0.1,
            volatility: 0.25,
            risk_premium: 0.03,
            years: 3,
            targets: vec![110.0, 120.0, 130.0],
            pays: "share".into(),
            payment: 10.0,
            share: 0.3,
            cap: Some(30.0),
            discount_rate: 0.06,
            simulations: 20_000,
            seed: 1,
        }
    }
}

fn wandering(i: Wandering, _: &mut Notes) -> Answer {
    let mut rng = Rng::new(i.seed);
    let drift = (1.0 + i.growth).ln() - i.risk_premium - 0.5 * i.volatility * i.volatility;
    let factors: Vec<f64> = (1..=i.years).map(|t| (1.0 + i.discount_rate).powi(-(t as i32))).collect();
    let (mut reached, mut paid) = (vec![0usize; i.years], vec![0.0; i.years]);
    let (mut totals, mut capped) = (Vec::with_capacity(i.simulations), 0usize);
    for _ in 0..i.simulations {
        let (mut x, mut left, mut today) = (i.metric, i.cap.unwrap_or(f64::MAX), 0.0);
        for t in 0..i.years {
            x *= (drift + i.volatility * rng.normal()).exp();
            let target = at(&i.targets, t);
            if x < target {
                continue;
            }
            reached[t] += 1;
            let due = if i.pays == "fixed" { i.payment } else { i.share * (x - target) };
            let pay = due.min(left);
            capped += usize::from(due > left);
            left -= pay;
            paid[t] += pay;
            today += pay * factors[t];
        }
        totals.push(today);
    }
    let n = i.simulations as f64;
    Ok(json!({
        "earnout_today": totals.iter().sum::<f64>() / n,
        "spread": simulated(&totals),
        "years": (0..i.years).map(|t| json!({
            "year": t + 1, "target": at(&i.targets, t), "chance_reached": reached[t] as f64 / n,
            "expected_payment": paid[t] / n,
            "discount_factor": factors[t], "present_value": paid[t] / n * factors[t],
        })).collect::<Vec<_>>(),
        "chance_of_nothing": totals.iter().filter(|t| **t == 0.0).count() as f64 / n,
        "payments_cut_by_the_cap": capped,
        "simulations": i.simulations,
    }))
}

#[derive(Serialize, Deserialize)]
struct Right {
    kind: String,
    years: f64,
    payment: f64,
    probability: f64,
    discount_rate: f64,
    market_price: Option<f64>,
    share_price: f64,
    guaranteed: f64,
    floor: f64,
    volatility: f64,
    rate: f64,
    credit_spread: f64,
}

impl Default for Right {
    fn default() -> Self {
        Self {
            kind: "event".into(),
            years: 2.0,
            payment: 5.0,
            probability: 0.4,
            discount_rate: 0.08,
            market_price: Some(1.2),
            share_price: 50.0,
            guaranteed: 52.0,
            floor: 40.0,
            volatility: 0.3,
            rate: 0.04,
            credit_spread: 0.01,
        }
    }
}

fn right(i: Right, notes: &mut Notes) -> Answer {
    if i.kind == "event" {
        let factor = (1.0 + i.discount_rate).powf(-i.years);
        let value = i.payment * i.probability * factor;
        let mut out = json!({
            "value": value,
            "steps": [
                step("Expected payment", "payment × chance", i.payment * i.probability),
                step("Discount factor", "1 / (1 + rate) ^ years", factor),
                step("Value of the right", "expected payment × discount factor", value),
            ],
        });
        if let Some(p) = i.market_price {
            let chance = p / (i.payment * factor);
            notes.when(i.payment == 0.0, "Without a payment the market price says nothing of the chance.");
            notes.when(
                chance > 1.0,
                "The market price is more than the discounted payment: no chance explains it at this rate.",
            );
            out["chance_in_the_market_price"] = json!(if chance <= 1.0 { chance } else { f64::NAN });
        }
        return Ok(out);
    }
    if i.floor > i.guaranteed {
        return Err("The floor is above the guaranteed price.".into());
    }
    let put = |strike| option(false, i.share_price, strike, i.years, i.rate, i.volatility);
    // It is a promise of the buyer's, so worth less the weaker the buyer.
    let trust = (-i.credit_spread * i.years).exp();
    let value = (put(i.guaranteed) - put(i.floor)) * trust;
    let pays = |p: f64| (i.guaranteed - p.max(i.floor)).max(0.0);
    Ok(json!({
        "value": value,
        "most_paid": i.guaranteed - i.floor,
        "share_and_right": i.share_price + value,
        "by_price": (0..=20).map(|k| i.guaranteed * 1.5 * f64::from(k) / 20.0).map(|p| json!({"share_price": p, "pays": pays(p), "together": p + pays(p)})).collect::<Vec<_>>(),
        "steps": [
            step("Put at the guaranteed price", "Black and Scholes", put(i.guaranteed)),
            step("Put at the floor", "Black and Scholes", put(i.floor)),
            step("Trust in the buyer", "e ^ (−extra yield × years)", trust),
            step("Value of the right", "(first put − second put) × trust", value),
        ],
    }))
}

// ---- premiums --------------------------------------------------------------

#[derive(Serialize, Deserialize)]
struct Seen {
    name: String,
    price: f64,
}

#[derive(Serialize, Deserialize)]
struct Premium {
    offer: f64,
    prices: Vec<Seen>,
    past_premiums: Vec<f64>,
    shares: f64,
    net_debt: f64,
    ebitda: f64,
    net_income: f64,
}

impl Default for Premium {
    fn default() -> Self {
        let p = |name: &str, price| Seen { name: name.into(), price };
        Self {
            offer: 26.0,
            prices: vec![
                p("Before any rumour", 20.0),
                p("A month before", 19.0),
                p("Average of 90 days", 18.5),
                p("Highest of 52 weeks", 24.0),
            ],
            past_premiums: vec![0.18, 0.22, 0.27, 0.31, 0.35, 0.42],
            shares: 100.0,
            net_debt: 400.0,
            ebitda: 260.0,
            net_income: 120.0,
        }
    }
}

fn premium(i: Premium, notes: &mut Notes) -> Answer {
    let equity = i.offer * i.shares;
    let first = i.offer / i.prices[0].price - 1.0;
    let mut out = json!({
        "premium": first,
        "paid_over_the_market": (i.offer - i.prices[0].price) * i.shares,
        "prices": i.prices.iter().map(|p| json!({"name": p.name, "price": p.price, "premium": i.offer / p.price - 1.0})).collect::<Vec<_>>(),
        "equity_value": equity,
        "enterprise_value": equity + i.net_debt,
        "ev_to_ebitda": if i.ebitda > 0.0 { Some((equity + i.net_debt) / i.ebitda) } else { None },
        "price_to_earnings": if i.net_income > 0.0 { Some(equity / i.net_income) } else { None },
    });
    notes.when(i.ebitda <= 0.0 || i.net_income <= 0.0, "A multiple of a figure that is not above 0 means nothing.");
    if !i.past_premiums.is_empty() {
        let below = i.past_premiums.iter().filter(|p| **p < first).count() as f64;
        let equal = i.past_premiums.iter().filter(|p| **p == first).count() as f64;
        out["past_premiums"] = spread(&i.past_premiums);
        out["higher_than_this_share_of_past_deals"] = json!((below + 0.5 * equal) / i.past_premiums.len() as f64);
        out["offers_at_past_premiums"] = json!([("Lower quarter", 0.25), ("Middle", 0.5), ("Upper quarter", 0.75)]
            .iter()
            .map(|(k, q)| {
                let p = quantile(&i.past_premiums, *q);
                json!({"case": k, "premium": p, "offer": i.prices[0].price * (1.0 + p)})
            })
            .collect::<Vec<_>>());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::super::run;
    use super::super::tests::{close, get, near};
    use super::*;

    /// Buyer 100 shares at 10 earning 100, target 50 shares at 8 earning 40.
    fn plain(cash: f64, debt: f64) -> Value {
        json!({
            "buyer_price": 10, "buyer_shares": 100, "buyer_net_income": 100, "target_price": 8, "target_shares": 50,
            "target_net_income": 40,
            "premium": 0.25, "cash_share": cash, "debt_share": debt, "cash_yield": 0.04, "debt_rate": 0.08, "tax": 0.25,
            "fees": 0,
            "target_book_value": 200, "write_up": 0, "buyer_growth": 0, "target_growth": 0, "years": 1, "synergies": 0,
            "phase_in": [1], "integration_costs": [],
        })
    }

    #[test]
    fn earnings_a_share_by_hand() {
        // 10 for each of 50 shares is 500, 50 new shares at 10. Together 140
        // over 150 shares is 0.9333, against 1 alone: 6.67% less.
        let v = run("merger", plain(0.0, 0.0)).unwrap();
        let y = &v["years"][0];
        close(y, "eps_together", 140.0 / 150.0, 1e-12);
        close(y, "change_share", -1.0 / 15.0, 1e-12);
        // Breaking even needs 10 more after tax: 13.33 before.
        close(y, "synergies_to_break_even", 10.0 / 0.75, 1e-9);
        close(&v["goodwill"], "goodwill", 300.0, 1e-12);
        // By debt: 500·8%·0.75 = 30 of interest, 110 over the old 100 shares.
        close(&run("merger", plain(0.0, 1.0)).unwrap()["years"][0], "eps_together", 1.1, 1e-12);
        // By cash: 500·4%·0.75 = 15 lost.
        close(&run("merger", plain(1.0, 0.0)).unwrap()["years"][0], "eps_together", 1.25, 1e-12);
        assert!(run("merger", plain(0.6, 0.5)).unwrap_err().contains("more than the whole"));
        // Those synergies do bring it back to 1.
        let mut even = plain(0.0, 0.0);
        even["synergies"] = json!(10.0 / 0.75);
        close(&run("merger", even).unwrap()["years"][0], "change", 0.0, 1e-12);
    }

    #[test]
    fn a_share_deal_adds_earnings_when_the_buyer_is_dearer() {
        // The rule of thumb: all in shares, earnings a share rise just when the
        // buyer's price-earnings ratio is above the one it pays.
        for (premium, rises) in [(-0.2, true), (0.0, false), (0.25, false), (-0.5, true)] {
            let mut i = plain(0.0, 0.0);
            i["premium"] = json!(premium);
            let v = run("merger", i).unwrap();
            let dearer =
                get(&v["offer"], "buyer_price_to_earnings") > get(&v["offer"], "paid_price_to_earnings") + 1e-12;
            assert_eq!((get(&v["years"][0], "change") > 1e-12, dearer), (rises, rises), "{premium}");
        }
    }

    #[test]
    fn a_merger_shares_out_what_it_makes() {
        let v = run("merger", json!({})).unwrap();
        let sum = |k: &str| v[k].as_array().unwrap().iter().map(|r| get(r, "amount")).sum::<f64>();
        near(sum("uses"), sum("sources"), 1e-9);
        // The owners of both gain the savings less the fees, and no more.
        let w = &v["value"];
        near(
            get(w, "gain_of_target_holders") + get(w, "gain_of_buyer_holders"),
            get(w, "savings_today") - get(w, "fees"),
            1e-8,
        );
        // Savings by hand: 0.75·(40 − 60)/1.1 + 0.75·(75 − 30)/1.21 + 75/1.331 + 75/0.1/1.331.
        near(get(w, "savings_today"), -15.0 / 1.1 + 33.75 / 1.21 + 825.0 / 1.331, 1e-9);
        // Paid in cash alone, the target's holders gain the premium.
        let v = run("merger", json!({"cash_share": 1, "debt_share": 0})).unwrap();
        near(get(&v["value"], "gain_of_target_holders"), get(&v["value"], "premium_paid"), 1e-9);
    }

    #[test]
    fn contributions_by_hand() {
        // Net income 500 and 120: the target brings 120/620, so should hold it.
        let v = run("contribution", json!({})).unwrap();
        close(&v["figures"][2], "target_should_hold", 120.0 / 620.0, 1e-12);
        // x shares for one so that 100x/(200 + 100x) is that: x = 0.48.
        close(&v["figures"][2], "exchange_ratio", 0.48, 1e-12);
        // Revenue: 1500/6500 of 13900 is 3207.69, less 400 of debt, over 12000.
        close(&v["figures"][0], "target_should_hold", (1500.0 / 6500.0 * 13_900.0 - 400.0) / 12_000.0, 1e-12);
        // 0.52·100 new shares beside 200; and 0.52·50/20 is 30% over the market.
        close(&v["offered"], "target_holds", 52.0 / 252.0, 1e-12);
        close(&v, "premium_offered", 0.3, 1e-12);
    }

    #[test]
    fn collars_by_hand() {
        let find = |v: &Value, p: f64| {
            v["by_price"].as_array().unwrap().iter().find(|r| get(r, "buyer_price") == p).unwrap().clone()
        };
        // 26 held between 45 and 55; outside the ratio stops at 26/45 and 26/55.
        let v = run("collar", json!({})).unwrap();
        for p in [45.0, 50.0, 55.0] {
            close(&find(&v, p), "value_per_target_share", 26.0, 1e-12);
        }
        let last = v["by_price"].as_array().unwrap().last().unwrap().clone();
        close(&last, "exchange_ratio", 26.0 / 55.0, 1e-12);
        close(&last, "value_per_target_share", 26.0 / 55.0 * 77.0, 1e-12);
        // 0.52 shares between the two; outside the value stops at 0.52·45 and ·55.
        let v = run("collar", json!({"kind": "fixed_exchange"})).unwrap();
        close(&find(&v, 50.0), "exchange_ratio", 0.52, 1e-12);
        close(&v["by_price"].as_array().unwrap()[0], "value_per_target_share", 0.52 * 45.0, 1e-12);
        close(v["by_price"].as_array().unwrap().last().unwrap(), "value_per_target_share", 0.52 * 55.0, 1e-12);
    }

    #[test]
    fn a_collar_is_worth_its_average_payment() {
        // The options against a plain average over the price on closing day.
        let (s, r, t, v): (f64, f64, f64, f64) = (50.0, 0.04, 0.5, 0.3);
        for kind in ["fixed_value", "fixed_exchange"] {
            let (mut sum, mut all) = (0.0, 0.0);
            for k in -8_000..=8_000 {
                let z = f64::from(k) * 1e-3;
                let p = s * ((r - 0.5 * v * v) * t + v * t.sqrt() * z).exp();
                let c = p.clamp(45.0, 55.0);
                let pays = if kind == "fixed_value" { 26.0 / c * p } else { 0.52 * c };
                let w = super::super::super::math::pdf(z);
                sum += w * pays;
                all += w;
            }
            let got = run("collar", json!({"kind": kind})).unwrap();
            close(&got, "worth_today", sum / all * (-r * t).exp(), 1e-6);
        }
    }

    #[test]
    fn earnouts_by_hand() {
        // 40·0.7/1.1 + 60·0.5/1.21 + 100·0.25/1.4641.
        let v = run("earnout", json!({})).unwrap();
        close(&v, "earnout_today", 28.0 / 1.1 + 30.0 / 1.21 + 25.0 / 1.4641, 1e-9);
        close(&v, "highest_price", 400.0, 1e-12);
        // Chained, the chances are 0.7, 0.35 and 0.0875.
        let v = run("earnout", json!({"chained": true, "discount_rate": 0})).unwrap();
        close(&v, "earnout_today", 28.0 + 21.0 + 8.75, 1e-9);
    }

    #[test]
    fn a_simulated_earnout_meets_the_formula() {
        // Without a cap each year is an option on a lognormal figure, whose
        // growth takes the place of the interest rate.
        let input = |pays: &str| json!({"cap": null, "pays": pays, "simulations": 40_000, "seed": 5});
        let mu = 1.1_f64.ln() - 0.03;
        let v = run("earnout_monte_carlo", input("share")).unwrap();
        let mut whole = 0.0;
        for (t, target) in [(1.0, 110.0), (2.0, 120.0), (3.0, 130.0)] {
            whole += 0.3 * option(true, 100.0, target, t, mu, 0.25) * (mu * t).exp() / 1.06_f64.powf(t);
        }
        close(&v, "earnout_today", whole, 4.0 * get(&v["spread"], "standard_error"));
        let v = run("earnout_monte_carlo", input("fixed")).unwrap();
        for (t, target) in [(1.0_f64, 110.0_f64), (2.0, 120.0), (3.0, 130.0)] {
            let d = ((100.0 / target).ln() + (mu - 0.5 * 0.0625) * t) / (0.25 * t.sqrt());
            let chance = super::super::super::math::cdf(d);
            // Four standard errors of a share of 40,000.
            near(get(&v["years"][t as usize - 1], "chance_reached"), chance, 4.0 * (0.25_f64 / 40_000.0).sqrt());
        }
        // The cap holds in every run.
        let v = run("earnout_monte_carlo", json!({"cap": 5, "discount_rate": 0, "simulations": 2000})).unwrap();
        assert!(get(&v["spread"], "p95") <= 5.0 + 1e-12 && get(&v, "payments_cut_by_the_cap") > 0.0);
    }

    #[test]
    fn rights_by_hand() {
        // 5·0.4/1.08²; the market's 1.2 stands for a chance of 1.2·1.08²/5.
        let v = run("cvr", json!({})).unwrap();
        close(&v, "value", 2.0 / 1.1664, 1e-12);
        close(&v, "chance_in_the_market_price", 1.2 * 1.1664 / 5.0, 1e-12);
        let v = run("cvr", json!({"market_price": 9})).unwrap();
        assert!(v["chance_in_the_market_price"].is_null() && v["note"].is_string());
        // Due at once at 45: 52 − 45, and at 30 no more than 52 − 40.
        for (p, pays) in [(45.0, 7.0), (30.0, 12.0), (60.0, 0.0)] {
            let v = run("cvr", json!({"kind": "price_protection", "years": 0, "share_price": p})).unwrap();
            close(&v, "value", pays, 1e-12);
        }
    }

    #[test]
    fn premiums_by_hand() {
        // 26 over 20 is 30%; three of the six past ones are lower.
        let v = run("premium_analysis", json!({})).unwrap();
        close(&v, "premium", 0.3, 1e-12);
        close(&v, "higher_than_this_share_of_past_deals", 0.5, 1e-12);
        close(&v, "paid_over_the_market", 600.0, 1e-9);
        close(&v, "ev_to_ebitda", 3000.0 / 260.0, 1e-12);
    }
}
