# Market API (chart workspace)

The endpoints behind the **Chart**, **Screener**, **Heatmap** and **Alerts**
pages of sourdough-milk-quant. They sit beside the original `/api/*` routes,
which are unchanged.

## Market ids

One string names a market everywhere: `EXCHANGE:CODE`.

| Exchange | Example | Upstream | Live by |
|---|---|---|---|
| `BINANCE` | `BINANCE:BTCUSDT`, perpetual `BINANCE:BTCUSDT.P` | data-api.binance.vision / fapi.binance.com (blocked on some networks: then a 502 says so) | WebSocket |
| `BYBIT` | `BYBIT:ETHUSDT`, `BYBIT:ETHUSDT.P` | api.bybit.com v5 | WebSocket |
| `OKX` | `OKX:BTCUSDT`, `OKX:BTCUSDT.P` | www.okx.com v5 | WebSocket |
| `GATE` | `GATE:BTCUSDT`, `GATE:BTCUSDT.P` | api.gateio.ws v4 | polling |
| `MEXC` | `MEXC:SOLUSDT`, spot only | api.mexc.com v3 | polling |
| `BITGET` | `BITGET:BTCUSDT`, `BITGET:BTCUSDT.P` | api.bitget.com v2 | polling |
| `US` | `US:AAPL`, `US:BRK-B`, `US:SPX` | Yahoo | polling, delayed |
| `IDX` | `IDX:BBCA` (`BBCA.JK`), `IDX:COMPOSITE` (`^JKSE`) | Yahoo | polling, delayed |
| `FX` | `FX:EURUSD`, `FX:USDIDR` | Yahoo; its days begin at midnight in London, Sunday evening counted with Monday | polling |
| `CMD` | `CMD:XAUUSD`, `CMD:WTIUSD` or a raw future `CMD:ZW=F` | Yahoo | polling, delayed |
| `CME` | `CME:ES`, `CME:NQ` | Yahoo | polling, delayed |
| `HKEX` `SSE` `SZSE` `KRX` `TSE` `NSE` `BSE` `LSE` `XETR` `EURONEXT` `XAMS` `SIX` `MIL` `BME` `GPW` `ASX` `SGX` `TADAWUL` `BMFBOVESPA` … | `TSE:7203`, `HKEX:0700` | Yahoo, by suffix | polling, delayed |
| `CBOE` `TVC` | `CBOE:VIX`, `TVC:DXY`, `TVC:NI225` | Yahoo indices | polling, delayed |
| `YAHOO` | `YAHOO:^FTSE`, any raw Yahoo ticker | Yahoo | polling, delayed |

Answers name a market by its canonical id, whatever way it was asked for:
`NASDAQ:AAPL` comes back as `US:AAPL`, `US:BRK.B` as `US:BRK-B`.

Times are Unix **milliseconds**. A bar is the array `[t, o, h, l, c, v]`, `t`
its open time. Errors are `{ "error": "…" }` with a 4xx/5xx status: 400 a
malformed question, 404 no such market, 422 its exchange doesn't offer this,
502 its exchange can't be reached or failed, 503 with `Retry-After` when it
asked this server to slow down, 504 no answer in time. Prices of stocks are
adjusted for splits, not for dividends.

## Intervals

`1s 5s 15s 30s` (Binance spot only), `1m 3m 5m 15m 30m 1h 2h 4h 6h 8h 12h 1d
1w 1M`, and any custom `Nm` (≤1440), `Nh` (≤24), `Nd` (≤365), `Nw` (≤52), `NM`
(≤12). One the upstream lacks is built from the longest one it has that
divides it. Crypto minutes and hours restart at midnight UTC; stock bars count
from the start of each session.

### Sessions

`bars`, `export.csv` and the `bars` channel take an optional `session`, for
intervals shorter than a day:

| `session` | Markets | Bars |
|---|---|---|
| none | all | the exchange's usual ones: a stock's regular hours, a future's whole electronic session |
| `rth` | `CME` | a future's regular hours only, 9:30 to 16:15 in New York; minutes and hours count from 9:30 |
| `ext` | `US` stocks and funds | with the pre-market (4:00 to 9:30 in New York) and after-hours (16:00 to 20:00); minutes and hours count from 4:00 |

It changes nothing for any other market, or for days and longer; an unknown one
is a 400. The stream sends `session` back on every message of a subscription
that asked for one. Yahoo keeps the half hours these are built from for 59 days,
minutes for 29, and counts no volume outside a stock's regular hours.

## REST

| Route | Answer |
|---|---|
| `GET /api/market/search?q=&ex=&limit=` | `{results:[{id, code, name, exchange, type, delayed}]}`; `ex` optional exchange filter |
| `GET /api/market/info?id=` | `{id, code, name, exchange, type, currency, tick, decimals, timezone, session, delay_secs, live, depth, perp}` — `type` is `crypto`, `perp`, `stock`, `etf`, `fund`, `index`, `forex`, `commodity` or `future`; `session` is `"24x7"`, `"24x5"` (currencies) or `"0930-1600"`, and one that closes before it opens (`"1800-1700"`) began the evening before; `live` is true where it is pushed (Binance, Bybit, OKX); `depth`/`perp` say whether those routes work for it |
| `GET /api/market/bars?id=&interval=&session=&end=&limit=` | `{id, interval, source, delay_secs, bars:[[t,o,h,l,c,v]…], more}` oldest first. `end` (exclusive, ms) pages back; `limit` ≤ 5000, default 1000; `more` is false once the market's history has ended. Large custom intervals can bring fewer than `limit` at once (one answer is built from 15,000 smaller bars at most): go on by `more` |
| `GET /api/market/export.csv?id=&interval=&session=&end=&limit=` | the same as CSV: `time,open,high,low,close,volume` |
| `GET /api/market/quotes?ids=a,b,c` | `{quotes:[{id, price, prev_close, change, change_pct, high, low, volume, currency, ts, delay_secs} \| {id, error}]}` ≤ 100 ids, same order. In a list of more than a few Yahoo markets `high`, `low` and `volume` can be `null` at first and come later |
| `GET /api/market/extended?id=US:AAPL` | `{id, session:"pre"\|"post"\|null, price, change, change_pct, ts}` — the newest trade outside the regular hours and its move from the last regular close; all `null` while the regular session runs, when there is none since that close, or for a market without such hours |
| `GET /api/market/news?id=` | `{id, items:[{title, publisher, link, ts}]}` — newest first, at most 30, about this market; `link` is always `https://` or `http://`. From Yahoo's search and, where that has fewer than 3 (coins, futures), its RSS feed too. Many stocks outside the US have none in either: `items` is then empty |
| `GET /api/market/depth?id=&limit=` | `{id, ts, bids:[[price, qty]…], asks:[[price, qty]…]}` best first; `limit` ≤ 1000, default 100, or as deep as the exchange gives |
| `GET /api/market/perp?id=` | `{id, mark, index, funding_rate, next_funding, open_interest, open_interest_value}` |
| `GET /api/market/oi?id=&interval=&limit=` | `{id, interval, points:[[t, oi, oi_value]…]}`; `interval` is the period the exchange has that is closest below the one asked for. Not for Bitget (422) |
| `GET /api/market/footprint?id=&interval=&bars=&tick=` | `{id, interval, tick, bars:[{t, buy, sell, delta, levels:[[price, buy, sell]…]}…], partial}` from aggregated trades; `partial` when not every trade could be loaded: a busy market fills in with each request; Bybit and MEXC give only their newest 1000 trades (Bybit spot 60). `tick` can come back larger than asked, as whole steps of the market. Bars of up to 7 days; crypto only |
| `GET /api/market/liqmap?id=&window=12h\|24h\|3d\|7d` | `{id, window, period, times:[…], lo, hi, bins, levels, scale, above:{price, notional}\|null, below:{…}\|null, ts}` — an **estimate** of where open positions of a perpetual would be liquidated. `levels` is base64 of one byte a cell (0–16, strength against `scale`), column by column (`times`, each `period` ms long), `bins` rows a column from `lo` up to `hi`. `above`/`below` are the strongest bands of shorts over and longs under the price. Binance, Bybit, OKX and Gate; 400 for the others and for spot markets |
| `GET /api/market/gex?currency=BTC` | `{currency, spot, ts, strikes:[{strike, call_gex, put_gex, net_gex, call_oi, put_oi}…], call_wall, put_wall, zero_gamma, total}` from Deribit options; `BTC` and `ETH` only |
| `POST /api/screener` `{ids:[…], interval}` | `{interval, rows:[{id, last, change_pct, rsi, macd_hist, macd_cross, ema_trend, rvol, bb_pos, score, rating} \| {id, error}]}` ≤ 200 ids. `rating` −2…2 |
| `GET /api/heatmap?board=us\|idx\|crypto\|hk\|cn\|jp\|in\|uk\|de` | `{board, ts, source, items:[{id, code, name, sector, price, change_pct, cap, value_traded, volume, pe, pb, ytd_pct}…]}` largest first |

## Stream: `GET /ws/market`

The client asks, the server pushes. One upstream connection is shared by
everyone watching the same thing, and closed when nobody is.

```json
→ {"op":"sub","ch":"bars","id":"BINANCE:BTCUSDT","interval":"1m"}
→ {"op":"sub","ch":"depth","id":"BINANCE:BTCUSDT"}
→ {"op":"sub","ch":"trades","id":"BINANCE:BTCUSDT"}
→ {"op":"sub","ch":"book","id":"BINANCE:BTCUSDT"}
→ {"op":"sub","ch":"liqs","id":"BINANCE:BTCUSDT.P"}
→ {"op":"sub","ch":"quotes","ids":["US:AAPL","BINANCE:ETHUSDT"]}
→ {"op":"unsub", …the same fields}

← {"ch":"bars","id":"…","interval":"1m","bar":[t,o,h,l,c,v],"closed":false}
← {"ch":"depth","id":"…","ts":0,"bids":[[p,q]…],"asks":[[p,q]…]}
← {"ch":"trades","id":"…","trades":[[ts, price, qty, 1|-1]…]}        1 = buyer took
← {"ch":"book","id":"…","ts":0,"mid":0,"step":0,"rows":[[k,q]…],"obi":0}
← {"ch":"liqs","id":"…","liqs":[[ts, price, qty, 1|-1]…]}          1 = a long was closed (sold)
← {"ch":"quotes","quotes":[{…as /api/market/quotes}]}
← {"ch":"error","for":{…the request},"error":"…"}
```

Bars, trades and quotes that a slow client hasn't taken yet are merged, so it
misses no bar's last state. `depth` has up to 200 levels a side, at most five
times a second.

`book` is the whole order book once a second, `ts` being that second: what rests
within 3% of `mid`, summed into rows `step` high (row `k` is around `k*step`;
empty rows are left out; at most about 600 rows), and `obi`, the imbalance of
the best 20 levels a side, (bids − asks) / (bids + asks), averaged over the
second. How much of the 3% there is depends on the exchange: Binance (5000 levels
a side to begin with for spot, 1000 for perpetuals, and all that changes after)
and MEXC (5000) mostly fill it; Gate (1000, perpetuals 300), OKX (400), Bybit
(200) and Bitget (150, perpetuals 1000) reach a fraction of it on busy markets.

`liqs` are a perpetual's liquidations as the exchange tells them: Binance (the
largest of each second) and Bybit push them, OKX and Gate are asked every 5
seconds; Bitget has none and answers an `error`. Those of the last minute at
most, each once.

`quotes` replaces the connection's earlier quote list; the others add up.

## Workspace documents

Layouts, drawings, notes, watchlists, scripts, templates and settings are JSON
documents the backend stores without reading them.

| Route | |
|---|---|
| `GET /api/workspace/{kind}` | `{kind, items:[{id, body, updated_at}…]}` |
| `GET /api/workspace/{kind}/{id}` | `{id, body, updated_at}` or 404 |
| `PUT /api/workspace/{kind}/{id}` | body: the JSON document (≤ 1 MiB) → `{id, updated_at}` |
| `DELETE /api/workspace/{kind}/{id}` | `{deleted: true\|false}` |

`kind` and `id` are 1 to 64 of `A-Z a-z 0-9 _ . : -`. 413 for a larger body, 507
once there are 5000 documents or 64 MiB, 503 when `DATABASE_URL` is set and the
database can't be used.

Kept in Postgres with `DATABASE_URL`, else in the JSON file `WORKSPACE_FILE`
(default `./workspace.json`), so it works without a database.

## Alerts

Checked by the backend, so they fire with no page open. An alert:

```json
{ "id": 1, "market": "BINANCE:BTCUSDT", "interval": "1h",
  "conditions": [
    { "left": {"kind":"price"}, "op":"cross_up", "value": 100000 },
    { "left": {"kind":"rsi","period":14}, "op":"below", "value": 30 } ],
  "once": true, "active": true, "note": "", "expires_at": null,
  "created_at": 0, "triggered_at": null }
```

- 1 to 4 conditions, which must all hold at once. At most the first may be a
  crossing.
- `op`: `cross`, `cross_up`, `cross_down`, `above`, `below`.
- `left.kind`: `price`, `change_pct` (the bar's close against the one before),
  `rsi`, `ema`, `sma`, `macd_hist`, `volume`, `rvol`; `period` where it applies.
- instead of `value`, `right` may be another `left` (`price` crossing `ema`).
- `right` may also be a drawn line, which slopes on bar by bar:
  `{"kind":"line","t":<open time of a bar>,"p":<its price there>,"step":<added each bar>,"log":false,"until":null}`.
  Its level on the newest bar is `p + step * n`, or `p * step ^ n` with `log`,
  `n` being the bars since `t`. After `until` (ms) it has no level and can't
  fire. The server moves `t` and `p` along the line as bars pass, so that they
  stay within the bars it keeps.
- `drawing`: optional id of the drawing the alert is on, kept as it came.

| Route | |
|---|---|
| `GET /api/alerts` | `{alerts:[…]}` |
| `POST /api/alerts` | an alert without `id` → the alert. `markets:[…]` in place of `market` makes one for each → `{alerts:[…]}` |
| `PUT /api/alerts/{id}` | changed fields → the alert |
| `DELETE /api/alerts/{id}` | `{deleted}` |
| `GET /api/alerts/log?limit=` | `{items:[{id, alert_id, market, message, price, ts}…]}` newest first |

One that fires is also pushed on the original `/ws` as
`{"group":"ALERT_SOURCE","source":"alerts","kind":"alert","symbol":"<market id>","ts":0,"data":{"alert_id","message","price","log_id"}}`.
An alert that is not `once` waits 60 s before it can fire again.

## Paper orders

Beside the market orders of `/api/trade/order` (simulated money, needs
`DATABASE_URL`):

| Route | |
|---|---|
| `POST /api/trade/orders` | `{symbol, group, side, type:"limit"\|"stop", qty, price, take_profit?, stop_loss?}` → the pending order |
| `GET /api/trade/orders` | `{enabled, items:[{id, symbol, group, side, type, qty, price, take_profit, stop_loss, status, created_at, filled_at, fill_price, reason, oco}…]}` |
| `DELETE /api/trade/orders/{id}` | cancels it → `{id, status:"cancelled"}`; 409 when it has ended, 404 when there is none |

A buy that fills with `take_profit` / `stop_loss` leaves a pair of sell orders
of which one cancels the other. `/api/trade/order` takes the same two fields and
answers the ids of that pair in `orders`.

`status` is `pending`, `filled`, `cancelled` or `rejected`, with the `reason`.
`symbol` is a market id or, with its `group`, a symbol as `/api/quote` takes it;
it is kept as sent. Both are priced by the market the chart shows (`BTCUSDT` in
`crypto` is `BINANCE:BTCUSDT`, `BBCA.JK` is `IDX:BBCA`), and by Yahoo only where
there is no such market or its exchange doesn't answer.
Cash and position are checked when an order is placed and again when it fills;
neither is set aside for it in between, so one the account can no longer pay for
is rejected then. Without a database `enabled` is false and placing one is a 503.
