# Data Flow — where every number on the dashboard comes from

This document traces each piece of data end-to-end: the exact upstream provider,
the endpoint, whether it needs a key, whether it's streamed or polled, how often,
and which part of the UI finally shows it.

> Backend: **salt-bread-quant** (Rust/axum) · Frontend: **sourdough-milk-quant** (React/Vite)
> Nothing on the frontend talks to a provider directly — the backend is the single
> gateway. The browser only talks to the backend (`/ws` + `/api/*`).

---

## 1. The pipeline at a glance

```mermaid
flowchart LR
  subgraph Upstreams["Upstream providers"]
    BIN["Binance WS<br/>(data-stream.binance.vision)"]
    FIN["Finnhub<br/>WS + REST"]
    STO["stooq CSV"]
    YAH["Yahoo Finance<br/>v8 chart / v1 search"]
    FX["open.er-api.com<br/>/ TwelveData"]
    RSS["RSS feeds<br/>(CNBC, MarketWatch,<br/>CoinDesk, Antara…)"]
    FF["ForexFactory JSON<br/>(faireconomy.media)"]
    PG[("PostgreSQL")]
  end

  subgraph Backend["salt-bread-quant (Rust/axum)"]
    direction TB
    ADP["source adapters<br/>(one tokio task each,<br/>auto-restart w/ backoff)"]
    HUB["Hub<br/>broadcast channel +<br/>snapshot cache (DashMap) +<br/>news ring buffer"]
    API["REST handlers<br/>(on-demand + cached)"]
    WS["/ws endpoint<br/>(snapshot replay + live)"]
  end

  subgraph Frontend["sourdough-milk-quant (React)"]
    STORE["market store<br/>(one WebSocket)"]
    HOME["Home cards"]
    STAT["Statistics"]
    LEARN["Learning"]
  end

  BIN -- ticker --> ADP
  FIN -- stock/stock_trade --> ADP
  STO -- stock --> ADP
  YAH -- stock (IDX+commodities) --> ADP
  FX -- forex --> ADP
  RSS -- news --> ADP
  ADP --> HUB
  HUB --> WS --> STORE --> HOME
  YAH -- candles/quote/search --> API
  FX -- pair/currencies --> API
  FF -- calendar --> API
  PG <-- predictions --> API
  API --> STAT
  API --> LEARN
  API --> HOME
```

Two transport styles reach the browser:

- **Push (`/ws`)** — live market state. Sources publish a normalized *envelope* into
  the Hub; the Hub caches the latest per instrument and broadcasts. On connect a
  client gets the full snapshot, then every change. Used by all Home market cards.
- **Pull (`/api/*`)** — request/response for things that aren't a live per-symbol
  stream: history candles, symbol search, arbitrary FX pairs, the economic
  calendar, and the predictions journal.

---

## 2. The normalized envelope

Every message on `/ws` (and in `/api/snapshot`) has this exact shape regardless of
which upstream produced it (`src/model.rs`):

```json
{
  "group":  "MARKET_SOURCE | FINANCIAL_SOURCE | NEWS_SOURCE",
  "source": "binance | finnhub | stooq | yahoo | erapi | twelvedata | rss | mock",
  "kind":   "ticker | stock | stock_trade | forex | news",
  "symbol": "BTCUSDT | AAPL | XAUUSD | USD/IDR | cnbc.com",
  "ts":     1755400000000,
  "data":   { }
}
```

The frontend store (`state/store.tsx`) routes by `kind` (and `data.market`):

| `kind` | goes to store map | rendered by |
|---|---|---|
| `ticker` | `crypto` | Crypto spotlight |
| `stock`/`stock_trade` with `data.market="COMMODITY"` | `commodities` | Commodities spotlight |
| `stock`/`stock_trade` otherwise | `stocks` (split IDX vs US by `data.market`) | IHSG + S&P 500 cards |
| `forex` | `forex` | Currency card |
| `news` | `news` | Market News |

---

## 3. Live sources (pushed over `/ws`)

Each adapter is an independent tokio task supervised in `src/sources/mod.rs`
(auto-restart with exponential backoff — a dead upstream never kills the process).

### 3.1 Crypto — `MARKET_SOURCE` · `src/sources/binance.rs`
- **Provider:** Binance combined stream, `wss://{BINANCE_WS_URL}/stream?streams=<sym>@miniTicker`
  - Default `BINANCE_WS_URL=wss://stream.binance.com:9443`.
  - **On networks that block Binance** (e.g. many Indonesian ISPs) it falls back to
    `wss://data-stream.binance.vision` after 10 s — same public market-data stream,
    reachable. Setting that address skips the wait.
- **Auth:** none. **Mechanism:** true WebSocket stream, ~real-time (ms).
- **Symbols:** `CRYPTO_SYMBOLS` (default `btcusdt,ethusdt,solusdt`).
- **Publishes:** `kind:"ticker"`, `data:{ price, open, high, low, volume, change_pct }`.

### 3.2 US stocks — `FINANCIAL_SOURCE` · `src/sources/finnhub.rs`
- **Provider:** Finnhub. Two tasks when `FINNHUB_API_KEY` is set:
  - `run_ws` → `wss://ws.finnhub.io/?token=…`, subscribes to trades → `kind:"stock_trade"` (real-time ticks).
  - `run_quotes` → `GET https://finnhub.io/api/v1/quote?symbol=…` every ~10 s → `kind:"stock"` (OHLC, prev close, change %).
- **Fallback (no key):** `run_stooq` → `https://stooq.com/q/l/?s=…&f=sd2t2ohlcv&e=csv`, delayed, `kind:"stock"`.
- **Symbols:** `STOCK_SYMBOLS` (default `AAPL,MSFT,NVDA,TSLA`). `data.market="US"`.

### 3.3 IDX stocks + commodities — `FINANCIAL_SOURCE` · `src/sources/yahoo.rs`
- **Provider:** Yahoo Finance chart API (keyless):
  `https://query1.finance.yahoo.com/v8/finance/chart/<sym>?interval=1d&range=1d`.
- **Auth:** none. **Mechanism:** polling every `IDX_POLL_SECS` (default 8 s, min 5),
  250 ms between symbols. Slightly delayed — true real-time IDX is a paid feed.
- **IDX symbols:** `IDX_SYMBOLS` (`^JKSE` = IHSG index, `.JK` = IDX tickers) → `data.market="IDX"` (or `INDEX`).
- **Commodities:** `COMMODITY_SYMBOLS` (default gold/silver/platinum/WTI/brent/natgas/copper).
  Logical tickers map to Yahoo **futures** symbols in `commodity_meta()`:
  `XAUUSD→GC=F`, `XAGUSD→SI=F`, `XPTUSD→PL=F`, `WTIUSD→CL=F`, `BRENTUSD→BZ=F`,
  `NATGAS→NG=F`, `COPPER→HG=F` (Yahoo delisted spot `XAUUSD=X`; front-month futures
  track spot within a small basis). `data.market="COMMODITY"`, `data.name="Gold"`, etc.

### 3.4 Forex — `FINANCIAL_SOURCE` · `src/sources/forex.rs`
- **Provider:** `TWELVEDATA_API_KEY` set → `https://api.twelvedata.com/exchange_rate` (per pair, ~15 s);
  otherwise keyless `https://open.er-api.com/v6/latest/<base>` (one request per base, refreshed ~hourly upstream).
- **Pairs:** `FOREX_PAIRS` (default `USD/IDR,EUR/USD,USD/JPY`), polled every `FOREX_POLL_SECS`.
- **Publishes:** `kind:"forex"`, `data:{ base, quote, rate, delayed }`.

### 3.5 News — `NEWS_SOURCE` · `src/sources/rss.rs`
- **Provider:** RSS feeds (keyless). `NEWS_FEEDS=default` = MarketWatch, CNBC (markets + finance),
  CoinDesk, Antara (ekonomi). Or a comma-separated list of feed URLs.
- **Mechanism:** poll every `NEWS_POLL_SECS` (default 60 s), dedup by GUID/link, kept in a
  200-item ring buffer. **Publishes:** `kind:"news"`, `data:{ title, link, source, published }`.

### Mock mode
`MOCK_SOURCES=1` runs `src/sources/mock.rs` instead of all of the above — simulated
crypto/stocks/commodities/forex/news through the identical Hub pipeline (offline dev, no keys).

---

## 4. On-demand sources (pulled via `/api/*`)

| Endpoint | Provider / source | Auth | Cache | Used by |
|---|---|---|---|---|
| `GET /api/health` | backend config | — | — | debugging |
| `GET /api/snapshot` | Hub cache | — | live | debugging / SSR |
| `GET /api/news` | Hub news buffer | — | live | — |
| `GET /api/forex?base=&quote=` | open.er-api.com | none | 5 min per base | Currency picker (non-streamed pairs) |
| `GET /api/currencies` | open.er-api.com | none | 5 min | Currency dropdowns |
| `GET /api/calendar` | **ForexFactory** weekly JSON `nfs.faireconomy.media/ff_calendar_thisweek.json` | none | 15 min | **Economic Calendar** card (High/Medium, upcoming) |
| `GET /api/search?q=` | Yahoo `v1/finance/search` | none | — | stock search (autocomplete) |
| `GET /api/quote?symbol=&group=` | the market the chart shows (§4.1), else Yahoo `v8/finance/chart` meta | none | 1–3 s | quote for a searched symbol |
| `GET /api/universe?group=us\|idx\|commodity` | **Live lists, no manual editing:** S&P 500 constituents CSV (GitHub `datasets/s-and-p-500-companies`) · every IDX company via Yahoo lookup enumerated by "Tbk" (paged) · commodities = curated flagships + Yahoo futures whose name is a commodity | none | 24 h (1 h if an upstream was down → embedded `data/*.json` fallback) | scrollable Home universes, search |
| `POST /api/trade/deposit` · `POST /api/trade/order` · `GET /api/trade/portfolio` | **PostgreSQL** `trade_ledger` — paper trading (simulated cash, fills at the live quote) | — | DB | **Trade** page |
| `GET /api/history?symbol=&group=&range=&interval=` | Yahoo `v8/finance/chart` | none | — | **Statistics** candlestick chart + indicators |
| `GET /api/predictions` · `POST /api/predictions` | **PostgreSQL** (optional) | — | DB | **Learning** journal / Save prediction |

**Why Yahoo backs everything on-demand:** it's the one upstream reachable from every
network here and covers all instrument classes with one endpoint. `src/history.rs`
maps a logical `(symbol, group)` to the Yahoo symbol: crypto `BTCUSDT→BTC-USD`,
commodity `XAUUSD→GC=F`, forex `USD/IDR→USDIDR=X`, stocks → the ticker itself.
(Yahoo's batched `v7/quote` now returns 401 without a crumb, so we use per-symbol `v8/chart`.)

---

### 4.1 Chart workspace — `/api/market/*`, `/ws/market` · `src/market/`

Specified in [docs/market-api.md](./docs/market-api.md). Nothing here needs a key.

| Data | Provider | How | Cache |
|---|---|---|---|
| Crypto bars, book, trades, quotes | Binance (`data-api.binance.vision`, perpetuals `fapi.binance.com`), Bybit v5, OKX v5 | WebSocket, REST while that is down | bars 1 s, older pages 2–10 min |
| the same | Gate v4, MEXC v3, Bitget v2 | REST every 1.5–2 s while watched | the same |
| Stocks, indices, FX, futures | Yahoo `v8/finance/chart` and `spark` | REST every 6 s while watched | 4 s |
| Extended hours · news of a market | Yahoo chart with `includePrePost` · `v1/finance/search`, and with under 3 items there (coins, futures) the RSS of `feeds.finance.yahoo.com` | on request | 30 s · 5 min |
| Whole book (`book`) | the same kept book as `depth` | once a second | — |
| Liquidations | Binance `forceOrder`, Bybit `allLiquidation`; OKX, Gate REST | WebSocket; every 5 s | — |
| Liquidation map | bars, taker volume and open interest of Binance, Bybit, OKX, Gate — a **model**, not data | on request | until the next period |
| Footprint | aggregated trades of the exchange, counted into price rows | on request | kept 10 min |
| Options gamma | Deribit `get_book_summary_by_currency` | on request | 1 min |
| Heatmaps | TradingView scanner (`america`, `indonesia`, `coin`, …) | on request | 1 min |
| Symbol search | exchange lists (1 h) + Yahoo search | on request | 30 min |
| Workspace, alerts, alert log | **PostgreSQL**, else `WORKSPACE_FILE` | — | — |
| Paper orders | **PostgreSQL** `paper_orders`; filled at the live quote | checked every few seconds | — |

- **Etiquette:** a few requests at a time per host; a 429/418/403 rests the whole host
  for as long as its `Retry-After` says (longer each time), and answers meanwhile are a 503.
- **Blocked exchanges:** where a network blocks one, its markets answer a 502 that says so
  and the rest go on. Binance spot falls back to `data-stream.binance.vision` by itself.
- **Proxy:** `MARKET_PROXY` (else `HTTPS_PROXY`) carries every request and WebSocket of this
  section (`src/market/proxy.rs`); what goes wrong with the proxy itself is told as that.
- **Alerts** are checked on the same streams the charts use, grouped by market, and fire
  as `kind:"alert"` in group `ALERT_SOURCE` on `/ws`.
- **Mock mode** serves all of it for any id: prices are a function of the id and the time.

---

## 5. Statistics & Learning data path

- **Statistics** (`pages/Statistics.tsx`): pick group → symbol → method → Run.
  1. `GET /api/history` returns OHLC candles (Yahoo).
  2. Indicators (SMA/EMA/RSI/MACD/Bollinger/momentum) are computed **client-side**
     (`lib/indicators.ts`) — no server round-trip per method.
  3. **Save prediction** → `POST /api/predictions` (needs `DATABASE_URL`).
- **Learning** (`pages/Learning.tsx`): `GET /api/predictions` lists the journal + accuracy.
  A backend task (`score_loop` in `main.rs`) resolves each prediction when its horizon
  elapses by re-fetching the latest price and comparing to `price_at`.
- **Persistence is optional.** No `DATABASE_URL` → the journal is disabled and the rest
  of the app runs unchanged.

---

## 6. Real-time vs polled — summary

| Data | Path | Latency |
|---|---|---|
| Crypto | Binance WS → Hub → `/ws` | ~100 ms (true stream) |
| US stocks | Finnhub WS (trades) + REST (quotes) → `/ws` | ~1 s (free tier) |
| IDX + Gold/commodities | Yahoo v8 poll (`IDX_POLL_SECS`) → `/ws` | seconds (delayed) |
| Forex (streamed pairs) | er-api / TwelveData poll → `/ws` | 15 s – ~hourly |
| News | RSS poll (60 s) → `/ws` | ≤ 60 s |
| Economic calendar | ForexFactory JSON, 15-min cache → `/api/calendar` | up to 15 min |
| Statistics history | Yahoo v8 on request → `/api/history` | on demand |
| Chart workspace | exchange WebSocket → `/ws/market` | ~200 ms (Yahoo: 6 s + its delay) |

---

## 7. Configuration reference (`.env`)

```
# MARKET_SOURCE
CRYPTO_SYMBOLS=btcusdt,ethusdt,solusdt
BINANCE_WS_URL=wss://data-stream.binance.vision   # or stream.binance.com:9443

# FINANCIAL_SOURCE
FINNHUB_API_KEY=          # real-time US stocks (free); else stooq fallback
TWELVEDATA_API_KEY=       # faster forex (optional); else open.er-api.com
STOCK_SYMBOLS=AAPL,MSFT,NVDA,TSLA
IDX_SYMBOLS=^JKSE,BBCA.JK,BBRI.JK,TLKM.JK,ASII.JK
COMMODITY_SYMBOLS=XAUUSD,XAGUSD,XPTUSD,WTIUSD,BRENTUSD,NATGAS,COPPER
IDX_POLL_SECS=8           # Yahoo cadence for IDX + commodities (min 5)
FOREX_PAIRS=USD/IDR,EUR/USD,USD/JPY
FOREX_POLL_SECS=60

# NEWS_SOURCE
NEWS_FEEDS=default
NEWS_POLL_SECS=60

# persistence (optional, M3)
DATABASE_URL=postgres://quant:quant@localhost:5432/quant   # enables Learning journal

# chart workspace without DATABASE_URL
WORKSPACE_FILE=./workspace.json

# server / dev
PORT=8080
MOCK_SOURCES=0            # 1 = simulated data, no network/keys
```

See [ARCHITECTURE.md](./ARCHITECTURE.md) for the milestone roadmap and component layout.
