//! Trades a strategy's orders over past bars.
//!
//! An order given at a bar's close is filled at the next bar's open: nothing is
//! ever traded at a price the decision was made from. Stops and targets are
//! watched inside each bar; when one bar reaches both, the stop counts, as the
//! bar doesn't tell which came first.

use serde::Serialize;

use crate::market::Bar;

const YEAR_MS: f64 = 365.25 * 86_400_000.0;

/// What trading costs and what it may do. Rates are fractions: 0.001 is 0.1%.
#[derive(Clone, Debug)]
pub struct Rules {
    pub cash: f64,
    /// Of what is traded, each way, and its least amount.
    pub fee: f64,
    pub fee_min: f64,
    /// On top, for sales only.
    pub sell_tax: f64,
    /// How much worse than the price a market order fills.
    pub slip: f64,
    /// Units are traded in multiples of this; 0 for any fraction.
    pub lot: f64,
    /// The most that may be held, long and short together, for each 1 of equity.
    pub leverage: f64,
    /// A year's cost of borrowed shares, and of borrowed money.
    pub borrow: f64,
    pub interest: f64,
    /// Fractions from the entry price, and from the best price since.
    pub stop: Option<f64>,
    pub target: Option<f64>,
    pub trail: Option<f64>,
    pub short: bool,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            cash: 100_000.0,
            fee: 0.0,
            fee_min: 0.0,
            sell_tax: 0.0,
            slip: 0.0,
            lot: 0.0,
            leverage: 1.0,
            borrow: 0.0,
            interest: 0.0,
            stop: None,
            target: None,
            trail: None,
            short: true,
        }
    }
}

/// For each bar, the part of equity to hold from the next open on: negative is
/// short, and `None` leaves things as they are.
pub type Orders = Vec<Option<f64>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Signal,
    Stop,
    Target,
    Trail,
    /// The account was used up.
    Ruin,
    /// Still held at the end.
    Open,
}

/// From nothing held to nothing held.
#[derive(Clone, Debug, Serialize)]
pub struct Trade {
    /// Which of the markets given.
    pub asset: usize,
    pub long: bool,
    pub opened: i64,
    pub closed: i64,
    pub bars: usize,
    /// The most held at once.
    pub units: f64,
    pub entry: f64,
    pub exit: f64,
    /// After fees and borrowing.
    pub pnl: f64,
    pub pnl_pct: f64,
    /// The furthest against and for the trade, in percent of its entry.
    pub worst_pct: f64,
    pub best_pct: f64,
    pub reason: Reason,
}

#[derive(Clone, Debug, Default)]
pub struct Run {
    pub times: Vec<i64>,
    /// At each close.
    pub equity: Vec<f64>,
    /// Held long and short together, and long less short, for each 1 of equity.
    pub gross: Vec<f64>,
    pub net: Vec<f64>,
    pub trades: Vec<Trade>,
    pub fees: f64,
    pub slippage: f64,
    pub financing: f64,
    /// Value traded.
    pub traded: f64,
    pub fills: usize,
    pub ruined: bool,
}

/// What is held of one market since it was last flat.
#[derive(Clone, Debug, Default)]
struct Held {
    units: f64,
    /// Average price paid.
    entry: f64,
    opened: usize,
    /// Units and money of what was bought into it and taken out.
    most: f64,
    into: (f64, f64),
    out: (f64, f64),
    /// Money in and out, all costs counted.
    flow: f64,
    high: f64,
    low: f64,
}

struct Book<'a> {
    rules: &'a Rules,
    markets: &'a [&'a [Bar]],
    cash: f64,
    held: Vec<Held>,
    run: Run,
}

impl Book<'_> {
    fn value(&self, price: impl Fn(usize) -> f64) -> f64 {
        self.cash + self.held.iter().enumerate().map(|(a, h)| h.units * price(a)).sum::<f64>()
    }

    fn gross(&self, price: impl Fn(usize) -> f64) -> f64 {
        self.held.iter().enumerate().map(|(a, h)| h.units.abs() * price(a)).sum()
    }

    /// Trades `q` units, negative to sell, near `price` in bar `i`. A limit
    /// order fills at its price, others a little worse.
    fn fill(&mut self, a: usize, q: f64, price: f64, i: usize, reason: Reason) {
        let r = self.rules;
        let slip = if reason == Reason::Target { 0.0 } else { r.slip };
        let paid = price * (1.0 + slip * q.signum());
        let value = q.abs() * paid;
        let fee = (value * r.fee).max(r.fee_min) + if q < 0.0 { value * r.sell_tax } else { 0.0 };
        self.cash -= q * paid + fee;
        self.run.fees += fee;
        self.run.slippage += q.abs() * price * slip;
        self.run.traded += value;
        self.run.fills += 1;

        let h = &mut self.held[a];
        if h.units == 0.0 {
            *h = Held { opened: i, high: paid, low: paid, ..Held::default() };
        }
        h.flow -= q * paid + fee;
        let after = h.units + q;
        let side = if h.units == 0.0 { &mut h.into } else if h.units.signum() == q.signum() { &mut h.into } else { &mut h.out };
        side.0 += q.abs();
        side.1 += value;
        if h.units == 0.0 || h.units.signum() == q.signum() {
            h.entry = h.into.1 / h.into.0;
        }
        h.most = h.most.max(after.abs());
        // What rounding leaves of a closed position is nothing.
        if after.abs() <= h.most * 1e-12 {
            self.close(a, i, paid, reason);
        } else {
            h.units = after;
        }
    }

    /// Writes down the trade in `a` as over, or as it stands when still open.
    fn close(&mut self, a: usize, i: usize, last: f64, reason: Reason) {
        let bars = self.markets[a];
        let h = &mut self.held[a];
        let long = if h.units != 0.0 { h.units > 0.0 } else { true };
        h.high = h.high.max(last);
        h.low = h.low.min(last);
        let left = if reason == Reason::Open { h.units } else { 0.0 };
        let out = (h.out.0 + left.abs(), h.out.1 + left.abs() * last);
        let pnl = h.flow + left * last;
        let (up, down) = ((h.high / h.entry - 1.0) * 100.0, (h.low / h.entry - 1.0) * 100.0);
        self.run.trades.push(Trade {
            asset: a,
            long,
            opened: bars[h.opened].t,
            closed: bars[i].t,
            bars: i - h.opened,
            units: h.most,
            entry: h.entry,
            exit: out.1 / out.0,
            pnl,
            pnl_pct: pnl / h.into.1 * 100.0,
            worst_pct: if long { down } else { -up },
            best_pct: if long { up } else { -down },
            reason,
        });
        if reason != Reason::Open {
            *h = Held::default();
        }
    }

    /// The orders of the close before, at the open of bar `i`.
    fn open(&mut self, i: usize, orders: &[Orders]) {
        let at = |a: usize| self.markets[a][i].o;
        let equity = self.value(at);
        if equity <= 0.0 {
            return;
        }
        let r = self.rules;
        let round = |u: f64| if r.lot > 0.0 { (u / r.lot + u.signum() * 1e-9).trunc() * r.lot } else { u };
        let mut wants: Vec<(usize, f64)> = Vec::new();
        for (a, o) in orders.iter().enumerate() {
            let Some(part) = o[i - 1].filter(|p| p.is_finite()) else { continue };
            let part = if r.short { part } else { part.max(0.0) };
            wants.push((a, round(part * equity / at(a))));
        }
        let price: Vec<f64> = (0..self.markets.len()).map(at).collect();
        // Sales and covers first: they free the money for the rest.
        for &(a, want) in &wants {
            let have = self.held[a].units;
            let keep = if want * have > 0.0 { want } else { 0.0 };
            if have != 0.0 && keep.abs() < have.abs() {
                self.fill(a, keep - have, price[a], i, Reason::Signal);
            }
        }
        let more: Vec<(usize, f64)> =
            wants.into_iter().map(|(a, want)| (a, want - self.held[a].units)).filter(|(_, q)| *q != 0.0).collect();
        // Costs come out of the same money, so all buys shrink alike to fit.
        let need: f64 = more.iter().map(|&(a, q)| q.abs() * price[a] * (1.0 + r.slip) * (1.0 + r.fee)).sum();
        let least = more.len() as f64 * r.fee_min;
        let room = r.leverage * self.value(|a| price[a]) - self.gross(|a| price[a]) - least;
        let share = if need > room { (room / need).max(0.0) } else { 1.0 };
        for (a, q) in more {
            let q = round(q * share);
            // Not a trade for what rounding left.
            if q.abs() * price[a] > equity * 1e-9 {
                self.fill(a, q, price[a], i, Reason::Signal);
            }
        }
    }

    /// The stops and targets inside bar `i`.
    fn watch(&mut self, i: usize) {
        let r = self.rules;
        for a in 0..self.markets.len() {
            let h = &self.held[a];
            if h.units == 0.0 {
                continue;
            }
            let b = self.markets[a][i];
            // Seen from a long: `s` turns a short's prices over.
            let s = h.units.signum();
            let best = if s > 0.0 { h.high } else { h.low };
            let stop = r.stop.map(|p| (h.entry * (1.0 - s * p), Reason::Stop));
            let trail = r.trail.map(|p| (best * (1.0 - s * p), Reason::Trail));
            // The nearer of the two is the one reached first.
            let guard = [stop, trail].into_iter().flatten().max_by(|x, y| (x.0 * s).total_cmp(&(y.0 * s)));
            let goal = r.target.map(|p| h.entry * (1.0 + s * p));
            let (worst, top) = if s > 0.0 { (b.l, b.h) } else { (b.h, b.l) };
            let exit = match (guard, goal) {
                (Some((p, why)), _) if s * b.o <= s * p => Some((b.o, why)),
                (_, Some(p)) if s * b.o >= s * p => Some((b.o, Reason::Target)),
                (Some((p, why)), _) if s * worst <= s * p => Some((p, why)),
                (_, Some(p)) if s * top >= s * p => Some((p, Reason::Target)),
                _ => None,
            };
            if let Some((price, why)) = exit {
                let q = -h.units;
                self.fill(a, q, price, i, why);
            } else {
                let h = &mut self.held[a];
                h.high = h.high.max(b.h);
                h.low = h.low.min(b.l);
            }
        }
    }

    /// A bar's worth of borrowing.
    fn finance(&mut self, i: usize, ms: i64) {
        let years = ms as f64 / YEAR_MS;
        let mut cost = (-self.cash).max(0.0) * self.rules.interest * years;
        for (a, h) in self.held.iter_mut().enumerate() {
            if h.units < 0.0 {
                let c = -h.units * self.markets[a][i].c * self.rules.borrow * years;
                h.flow -= c;
                cost += c;
            }
        }
        self.cash -= cost;
        self.run.financing += cost;
    }
}

/// Trades `orders`, one list a market, over `markets`: bars that open at the
/// same times, all prices above 0.
pub fn trade(markets: &[&[Bar]], orders: &[Orders], rules: &Rules) -> Run {
    let n = markets.first().map_or(0, |m| m.len());
    assert!(markets.len() == orders.len() && markets.iter().all(|m| m.len() == n) && orders.iter().all(|o| o.len() == n));
    let mut book =
        Book { rules, markets, cash: rules.cash, held: vec![Held::default(); markets.len()], run: Run::default() };
    for i in 0..n {
        if !book.run.ruined {
            if i > 0 {
                book.open(i, orders);
            }
            book.watch(i);
            if i > 0 {
                book.finance(i, markets[0][i].t - markets[0][i - 1].t);
            }
        }
        let close = |a: usize| markets[a][i].c;
        let mut equity = book.value(close);
        if equity <= 0.0 && !book.run.ruined {
            for a in 0..markets.len() {
                if book.held[a].units != 0.0 {
                    let q = -book.held[a].units;
                    book.fill(a, q, close(a), i, Reason::Ruin);
                }
            }
            book.run.ruined = true;
        }
        if book.run.ruined {
            equity = 0.0;
        }
        let (gross, net) = (book.gross(close), equity - book.cash);
        book.run.times.push(markets[0][i].t);
        book.run.equity.push(equity);
        book.run.gross.push(if equity > 0.0 { gross / equity } else { 0.0 });
        book.run.net.push(if equity > 0.0 { net / equity } else { 0.0 });
    }
    for a in 0..markets.len() {
        if book.held[a].units != 0.0 {
            book.close(a, n - 1, markets[a][n - 1].c, Reason::Open);
        }
    }
    book.run.trades.sort_by_key(|t| (t.opened, t.asset));
    book.run
}

/// Orders from the part to hold at each bar: one where it changes. NaN, before
/// the indicators have settled, is nothing held.
pub fn on_change(parts: &[f64]) -> Orders {
    let mut last = 0.0;
    parts
        .iter()
        .map(|p| {
            let p = if p.is_finite() { *p } else { 0.0 };
            (p != std::mem::replace(&mut last, p)).then_some(p)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 86_400_000;

    fn bars(ohlc: &[[f64; 4]]) -> Vec<Bar> {
        ohlc.iter().enumerate().map(|(i, p)| Bar { t: i as i64 * DAY, o: p[0], h: p[1], l: p[2], c: p[3], v: 1.0 }).collect()
    }

    fn one(b: &[Bar], parts: &[f64], rules: &Rules) -> Run {
        trade(&[b], &[on_change(parts)], rules)
    }

    fn near(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-6 * (1.0 + b.abs()), "{a} is not {b}");
    }

    #[test]
    fn fills_at_the_next_open() {
        let b = bars(&[[10.0, 11.0, 9.0, 10.0], [20.0, 26.0, 19.0, 25.0], [30.0, 31.0, 29.0, 30.0], [40.0, 41.0, 39.0, 39.0]]);
        let r = one(&b, &[1.0, 1.0, 0.0, 0.0], &Rules { cash: 1000.0, ..Rules::default() });
        // Bought at 20, not at 10; sold at 40, not at 30.
        assert_eq!(r.equity, [1000.0, 1250.0, 1500.0, 2000.0]);
        let t = &r.trades[0];
        assert_eq!((t.entry, t.exit, t.units, t.pnl, t.bars, t.reason), (20.0, 40.0, 50.0, 1000.0, 2, Reason::Signal));
        near(t.best_pct, 100.0);
        near(t.worst_pct, -5.0);
    }

    #[test]
    fn costs_are_paid_from_the_same_money() {
        let b = bars(&[[10.0; 4], [10.0; 4], [10.0; 4]]);
        let rules = Rules { cash: 1000.0, fee: 0.01, sell_tax: 0.02, slip: 0.05, ..Rules::default() };
        let r = one(&b, &[1.0, 0.0, 0.0], &rules);
        // Bought for 10.50 and 1%: 1000 / 10.605 units. Sold for 9.50 less 3%.
        let units = 1000.0 / 10.605;
        near(r.trades[0].units, units);
        near(r.equity[2], units * 9.5 * 0.97);
        near(r.trades[0].pnl, r.equity[2] - 1000.0);
        near(r.slippage, units * 0.5 * 2.0);
        near(1000.0 - r.fees - r.slippage, r.equity[2]);
    }

    #[test]
    fn whole_lots_only() {
        let b = bars(&[[90.0; 4], [90.0; 4], [90.0; 4]]);
        let r = one(&b, &[1.0, 1.0, 1.0], &Rules { cash: 100_000.0, lot: 100.0, ..Rules::default() });
        assert_eq!((r.trades[0].units, r.trades[0].reason), (1100.0, Reason::Open));
        // Too little for one lot: no trade at all.
        let r = one(&b, &[1.0, 1.0, 1.0], &Rules { cash: 5_000.0, lot: 100.0, ..Rules::default() });
        assert!(r.trades.is_empty() && r.equity[2] == 5_000.0);
    }

    #[test]
    fn a_stop_beats_a_target_in_the_same_bar_and_a_gap_beats_both() {
        let rules = Rules { cash: 100.0, stop: Some(0.1), target: Some(0.1), ..Rules::default() };
        let hold = [1.0; 4];
        let both = bars(&[[10.0; 4], [10.0, 12.0, 8.0, 10.0], [10.0; 4], [10.0; 4]]);
        let r = one(&both, &hold, &rules);
        assert_eq!((r.trades[0].exit, r.trades[0].reason), (9.0, Reason::Stop));
        // Out until there is a new signal.
        assert_eq!(r.trades.len(), 1);
        near(r.equity[3], 90.0);
        let gap = bars(&[[10.0; 4], [10.0; 4], [7.0, 8.0, 6.0, 7.0], [7.0; 4]]);
        assert_eq!(one(&gap, &hold, &rules).trades[0].exit, 7.0);
        let goal = bars(&[[10.0; 4], [10.0, 10.5, 9.5, 10.0], [10.0, 11.5, 9.8, 11.2], [11.0; 4]]);
        let t = one(&goal, &hold, &rules).trades[0].clone();
        assert_eq!(t.reason, Reason::Target);
        near(t.exit, 11.0);
    }

    #[test]
    fn a_trailing_stop_follows_the_highs_of_bars_before() {
        let rules = Rules { cash: 100.0, trail: Some(0.1), ..Rules::default() };
        // The top of 20 and the low of 17.9 are of one bar: its order isn't
        // known, so the stop is still 10% under the 12 from before.
        let b = bars(&[[10.0; 4], [10.0, 12.0, 10.0, 12.0], [18.0, 20.0, 17.9, 19.0], [19.0, 19.0, 15.0, 16.0]]);
        let t = one(&b, &[1.0; 4], &rules).trades[0].clone();
        assert_eq!((t.closed, t.reason), (3 * DAY, Reason::Trail));
        near(t.exit, 18.0);
    }

    #[test]
    fn a_short_earns_the_fall_and_pays_to_borrow() {
        let b = bars(&[[10.0; 4], [10.0; 4], [8.0; 4], [8.0; 4]]);
        let r = one(&b, &[-1.0, -1.0, 0.0, 0.0], &Rules { cash: 100.0, ..Rules::default() });
        near(r.equity[3], 120.0);
        assert!(!r.trades[0].long);
        near(r.trades[0].pnl_pct, 20.0);
        assert_eq!(r.net[1], -1.0);
        let r = one(&b, &[-1.0, -1.0, 0.0, 0.0], &Rules { cash: 100.0, borrow: 0.36525, ..Rules::default() });
        // A thousandth a day, of 100 and then of 80.
        near(r.financing, 0.18);
        near(r.trades[0].pnl, 19.82);
        let r = one(&b, &[-1.0, -1.0, 0.0, 0.0], &Rules { cash: 100.0, short: false, ..Rules::default() });
        assert!(r.trades.is_empty());
        // A stop above the entry.
        let up = bars(&[[10.0; 4], [10.0, 11.5, 9.0, 11.0], [11.0; 4]]);
        let r = one(&up, &[-1.0; 3], &Rules { cash: 100.0, stop: Some(0.1), ..Rules::default() });
        near(r.trades[0].exit, 11.0);
        near(r.equity[2], 90.0);
    }

    #[test]
    fn turning_round_is_two_trades() {
        let b = bars(&[[10.0; 4], [10.0; 4], [12.0; 4], [9.0; 4], [9.0; 4]]);
        let r = one(&b, &[1.0, -1.0, -1.0, 0.0, 0.0], &Rules { cash: 100.0, ..Rules::default() });
        assert_eq!(r.trades.iter().map(|t| t.long).collect::<Vec<_>>(), [true, false]);
        // 100 to 120, then 10 short from 12 to 9.
        near(r.equity[4], 150.0);
        near(r.trades.iter().map(|t| t.pnl).sum::<f64>(), 50.0);
    }

    #[test]
    fn borrowed_money_costs_and_can_ruin() {
        let b = bars(&[[10.0; 4], [10.0; 4], [6.0; 4], [6.0; 4]]);
        let rules = Rules { cash: 100.0, leverage: 3.0, ..Rules::default() };
        let r = one(&b, &[3.0; 4], &rules);
        assert!(r.ruined && r.equity[1..] == [100.0, 0.0, 0.0]);
        assert_eq!(r.trades[0].reason, Reason::Ruin);
        // Asked for 3, allowed 2.
        let flat = bars(&[[10.0; 4]; 3]);
        let r = one(&flat, &[3.0; 3], &Rules { cash: 100.0, leverage: 2.0, interest: 0.36525, ..Rules::default() });
        near(r.gross[1], 200.0 / 99.9);
        near(r.financing, 0.1 + 0.1001);
    }

    #[test]
    fn several_markets_share_the_money() {
        let a = bars(&[[10.0; 4], [10.0; 4], [20.0; 4], [20.0; 4]]);
        let z = bars(&[[5.0; 4], [5.0; 4], [5.0; 4], [5.0; 4]]);
        let half = |i: usize| vec![Some(0.5), None, Some(0.5), None][i];
        let orders: Vec<Orders> = vec![(0..4).map(half).collect(), (0..4).map(half).collect()];
        let r = trade(&[&a, &z], &orders, &Rules { cash: 100.0, ..Rules::default() });
        near(r.equity[2], 150.0);
        // Half of the winner's gain is moved over at the third open.
        near(r.trades[0].units, 5.0);
        near(r.trades[1].units, 15.0);
        near(r.gross[3], 1.0);
        // More than all: both shrink alike.
        let all: Vec<Orders> = vec![vec![Some(1.0), None, None, None]; 2];
        let r = trade(&[&a, &z], &all, &Rules { cash: 100.0, ..Rules::default() });
        assert_eq!((r.trades[0].units, r.trades[1].units), (5.0, 10.0));
    }

    #[test]
    fn money_is_never_made_or_lost_on_the_way() {
        // Equity must be the start, plus the trades, less interest, whatever
        // the orders.
        let b = crate::quant::ta::tests::walk(400, 5);
        let mut r = crate::quant::math::Rng::new(9);
        let parts: Vec<f64> = (0..400).map(|_| (r.below(5) as f64 - 2.0) * 0.6).collect();
        let rules = Rules {
            fee: 0.0015, sell_tax: 0.001, slip: 0.0005, borrow: 0.03, stop: Some(0.05), target: Some(0.08),
            trail: Some(0.06), leverage: 1.5, ..Rules::default()
        };
        let run = one(&b, &parts, &rules);
        assert!(run.trades.len() > 50);
        near(run.equity[399], 100_000.0 + run.trades.iter().map(|t| t.pnl).sum::<f64>());
        assert!(run.gross.iter().all(|g| *g < 1.65));
    }
}
