# Quant Lab

The calculations behind the **Quant Lab** page of sourdough-milk-quant: testing
trading rules on the past, building and checking a portfolio, pricing options
and bonds, statistics and forecasts, and what a company is worth.

The code is in [`src/quant/`](../src/quant). It uses no outside service apart
from the market prices the rest of the app already reads.

## What is in it

### Backtest: 55 trading rules

| Group | Rules |
|---|---|
| Trend (21) | buy and hold, moving average crosses, MACD, Supertrend, Ichimoku, Aroon, parabolic stop, momentum, … |
| Breakout (6) | channel, Keltner, Bollinger, chandelier exit, dual thrust, range expansion |
| Mean reversion (12) | RSI, Bollinger, stochastic, Williams %R, losing streak, fading a gap, … |
| Volume (4) | on-balance volume, Chaikin money flow, volume-weighted average, breakout on volume |
| Calendar (3) | turn of the month, sell in May, day of the week |
| Several markets (9) | equal parts, momentum rotation, trend basket, calm markets, pair trading, leader and follower, … |

Five tests can be run with them:

- **Backtest:** one rule with one set of settings.
- **Compare all:** every rule on the same market.
- **Find settings:** tries many settings, and corrects the result for how many were tried.
- **Walk forward:** chooses settings on one stretch and judges them on the next.
- **Monte Carlo:** reshuffles the past to show how much was luck.

An order given at a bar's close is filled at the **next bar's open**. Fees,
sales tax, slippage, board lots, borrowing costs, stops and targets are counted.

### Portfolio: 10 calculators

Best weights (mean-variance, risk parity, hierarchical, Black-Litterman, lowest
tail risk and others), return against risk, whole shares to buy, what can be
lost (VaR and expected shortfall), performance, attribution, savings and
retirement, return of irregular payments, and what forecasts are worth.

### Pricing: 38 calculators

| Group | What |
|---|---|
| Options | price and Greeks by eight models, implied volatility, exotic options, strategies |
| Volatility | smile, surface, term structure, option chain |
| Bonds and rates | price, yield, duration, spreads, immunisation, yield curves, swaps, caps, futures, short-rate models |
| Credit and mortgages | Merton's default model, credit default swaps, loan losses, rating changes, mortgage pools and tranches |
| Other | convertibles, inflation-linked bonds, preferred shares, annuities, structured notes, leveraged funds, rolling futures, taxes |

### Statistics: 22 calculators

| Group | What |
|---|---|
| Tests | describe a market, random walk or not, compare averages, counts against luck, correct for many tries |
| Relations | regression, pairs that hold together, who helps to forecast whom, who moves first, common forces, groups |
| Volatility | five ways to measure it, GARCH forecasts |
| Forecasts | price forecasts with their past record, trend and season, times like now |
| Regimes | calm and stormy times, breaks, odd bars |
| Machine learning | linear, tree, forest, boosting, neighbours, Bayes and a small neural network, judged on unseen bars |
| Factors | does a factor sort markets, what drives a return |

### Valuation: 48 calculators

| Group | What |
|---|---|
| Intrinsic and relative value | cost of capital, discounted cash flow (also reversed and simulated), dividends, residual income, Graham, comparables, football field, sum of the parts |
| Deals and start-ups | buyout, merger, collar, earn-outs, contingent rights, venture capital methods, cap table, liquidation waterfall |
| Statements | ratios, DuPont, Piotroski, Altman and Beneish scores, inventory, depreciation |
| Property and funds | rental property, loans, fund performance, waterfalls, fees |
| Economics | parity, cross rates, Taylor rule, growth accounting, Fisher, equity premium, government debt, carry trade |

## Before you rely on a result

- **The past is not the future.** A rule that did well over old prices can lose
  from tomorrow on. The page says when a result may be luck.
- **Most forecasts are no better than "no change".** The forecast and machine
  learning calculators test that, and say so.
- **Valuation and most pricing calculators open with made-up figures.** They do
  not fetch company accounts, bond prices or interest rates: type in your own.
- **Stock prices are adjusted for splits, not for dividends.** Backtests of
  shares that pay dividends come out too low, buy and hold included.
- **Only markets that exist today can be picked,** so companies that failed are
  missing from every test over many shares. That makes results look better.
- **Prices from Yahoo are delayed** by about 10 minutes for Indonesian stocks.

## API

| Endpoint | What |
|---|---|
| `GET /api/quant/catalogue` | Every rule and calculator with its inputs, defaults, limits and outputs |
| `POST /api/quant/backtest/{kind}` | `backtest`, `compare`, `optimise`, `walk_forward` or `monte_carlo` |
| `POST /api/quant/{area}/{name}` | One calculator of `portfolio`, `pricing`, `stats` or `valuation` |

Inputs that are left out take the default in the catalogue. Rates are
fractions: `0.05` is 5%. Markets are written as in [market-api.md](./market-api.md).

```bash
# An option, with one input changed
curl -s localhost:8080/api/quant/pricing/option \
  -H 'content-type: application/json' -d '{"input": {"strike": 105}}'

# The calmest mix of three Indonesian banks, from two years of daily prices
curl -s localhost:8080/api/quant/portfolio/optimise \
  -H 'content-type: application/json' \
  -d '{"ids": ["IDX:BBCA", "IDX:BBRI", "IDX:BMRI"], "interval": "1d", "bars": 500,
       "input": {"method": "min_variance"}}'
```

An error is `{ "error": "…" }` with a 4xx status and a sentence that says what is
wrong. Each input has limits, so that one request can't keep the server busy.

The page draws its forms and results from the catalogue. A new calculator needs
a catalogue entry and a function in the backend, and no change to the page.

## FinceptTerminal

The list of what to build came from
[FinceptTerminal](https://github.com/Fincept-Corporation/FinceptTerminal)
(commit `cb5f4c7`). It is licensed under **AGPL-3.0**, whose terms would also
apply to this project if its code were copied. **None of it was.** Everything
here was written from published papers and textbooks, in Rust.

| FinceptTerminal | Here |
|---|---|
| Backtesting (five Python engines and Lean) | One engine; its robustness tests are included |
| Portfolio management, PyPortfolioOpt, fortitudo, ffn, QuantStats | Portfolio tab |
| Options, py_vollib | Pricing tab, and the Options page for gamma exposure |
| Fixed income | Pricing tab |
| Alternative investments | Pricing tab ("Other investments"), and property and funds in the Valuation tab |
| Corporate finance, financial analysis | Valuation tab |
| Economics | Valuation tab ("Economics") |
| statsmodels, functime, GluonTS | Statistics tab, without the deep learning models |
| AI Quant Lab (Qlib) | Statistics tab: features, factor tests and the simpler models |

### Not built, and why

| What | Why |
|---|---|
| "QuantLib Suite" (590 calculations) | It isn't in the repository: the screen calls Fincept's own paid server. The usual pricing and risk calculations were written here instead. |
| About 400 of the 497 files under `strategies` | They are samples and engine tests of QuantConnect's Lean, not trading ideas. The ideas among them are in the 55 rules. |
| Deep learning, reinforcement learning, the chart-reading model | They need Python, a graphics card and long training, which this backend doesn't have. |
| AI agents | They need a paid language model, and are not calculations. |
| More than 100 data sources | They are connections to other services, many with their own key. |
| Live trading through brokers | The backend has no login, so anyone who can reach it could trade. |
| Deal database, on-chain crypto figures, country and industry tables | They need data that this project doesn't have. |
| Checklists such as deal process quality or fund ethics | They are opinions turned into points, with no published formula. |

## How it was checked

- **Unit tests** cover every calculator. Trading rules, forecasts and the machine
  learning are also tested for not seeing the future: changing later prices must
  not change earlier results.
- **Known answers:** results are compared with closed formulas, calculations by
  hand and small published data sets, such as NIST's Longley regression. Most of
  the textbook examples were typed from memory, not looked up again.
- **Recalculated by other programs,** as samples:
  - in JavaScript: moving average backtests, portfolio risk and lowest-volatility
    weights, a regression, and the summary of a market
  - in Python (NumPy, SciPy): portfolio weights and risk
- **Tables:** the critical values of the random walk and pairs tests were read from
  [statsmodels](https://github.com/statsmodels/statsmodels). The Altman and Beneish
  formulas were compared with [published](https://en.wikipedia.org/wiki/Altman_Z-score)
  [sources](https://en.wikipedia.org/wiki/Beneish_M-score).
- **Bad input:** 1,732 requests with values at their limits, empty or wrong. None
  crashed, and on the optimised build each was answered within a second.

**Not compared with another program:** GARCH, the regime model, seasonal forecasts,
the machine learning models, and most of the pricing and valuation formulas. Check
an important number elsewhere before you act on it.

```bash
cargo test quant::
```
