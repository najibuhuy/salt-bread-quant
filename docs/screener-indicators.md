# Screener indicators

What the **RSI 14**, **MACD**, **Rel. volume** and **In the bands** columns of
the Screener page mean, and how each is calculated.

The screener works them out from each market's recent candles, on the interval
chosen at the top of the page (1 day by default). On 1 day, "14" means 14 days;
on 1 hour, it means 14 hours.

| Column | What it tells you | How to read it |
|---|---|---|
| **RSI 14** | How strong recent rises are compared with falls, from 0 to 100 | Above 70: risen fast ("overbought"). Below 30: fallen fast ("oversold"). |
| **MACD** | Whether momentum is turning up or down | Above 0: turning up. Below 0: turning down. ↑ or ↓: it crossed 0 within the last 3 candles. |
| **Rel. volume** | How busy trading is compared with normal | 1× is normal, 2× is twice the usual volume. |
| **In the bands** | Where the price sits in its usual range (the Bollinger Bands) | 0 is the lower band, 50 the middle, 100 the upper. It can go below 0 or above 100. |

A dash (—) means there isn't enough data for that column yet.

## How each is calculated

"Price" below is the closing price of a candle, or the latest price for a
candle that is still open.

### RSI 14

```
RSI = 100 − 100 / (1 + average gain / average loss)
```

The gains and losses are the changes from one candle to the next, averaged over
14 candles with Wilder's smoothing.

*Example:* average gain 2, average loss 1 → 100 − 100 / 3 = **66.7**

### MACD (12, 26, 9)

```
line      = EMA 12 − EMA 26
signal    = EMA 9 of the line
histogram = line − signal
```

EMA is an average that gives recent prices more weight. The column shows the
**histogram**, not the line.

*Example:* line 20, signal 15 → **5**

### Rel. volume

```
Rel. volume = this candle's volume / average volume of the 20 candles before it
```

*Example:* 30 million against a usual 10 million → **3×**

A candle that has only just opened has almost no volume. For the first 15% of
its time, the previous candle is used instead, unless the new one has already
passed it.

### In the bands (20, 2)

```
middle   = plain average of the last 20 prices
upper    = middle + 2 × standard deviation
lower    = middle − 2 × standard deviation
position = (price − lower) / (upper − lower) × 100
```

*Example:* bands at 900 and 1,100, price 1,050 → **75**

## How they feed the rating

The Rating column adds up points from RSI, MACD and Averages. **Rel. volume and
In the bands are not part of it.**

| Signal | Points |
|---|---|
| Price above its EMA 20 | +1, or +2 if EMA 20 is also above EMA 50 |
| Price below its EMA 20 | −1, or −2 if EMA 20 is also below EMA 50 |
| MACD above 0 / below 0 | +1 / −1 |
| MACD arrow ↑ / ↓ | +1 / −1 |
| RSI below 35, or from 55 to 70 | +1 |
| RSI from 35 to 45, or above 75 | −1 |

| Total | Rating |
|---|---|
| 3 or more | Strong buy |
| 1 or 2 | Buy |
| 0 | Neutral |
| −1 or −2 | Sell |
| −3 or less | Strong sell |

## Before relying on them

- **High RSI doesn't mean "sell".** In a strong trend, it can stay above 70 for
  a long time.
- **Don't compare MACD between markets.** It is in price units, so a 9,000
  rupiah stock naturally shows bigger numbers than a 100 rupiah one. Look at
  the sign and the arrow.
- **Rel. volume can look low during the day,** because the current candle isn't
  finished.
- **They describe past prices and don't predict the next move.** Use them to
  find markets worth a closer look on the chart.

## In the code

- Formulas: [`src/indicators.rs`](../src/indicators.rs), in `rsi`, `macd_hist`,
  `relative_volume` and `bollinger_position`
- Settings, rating and the new-candle rule: [`src/screener.rs`](../src/screener.rs),
  in `evaluate`
- The page itself: `src/pages/Screener.tsx` in sourdough-milk-quant
