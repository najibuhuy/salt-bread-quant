# Quant Dashboard — Architecture

> Backend: **salt-bread-quant** (Rust) · Frontend: **sourdough-milk-quant** (React)
> Goal: a real-time market dashboard with serious analytics, built to grow into a quant research platform.

## 1. Product overview

Three menus, deliberately simple:

| Menu | Purpose |
|---|---|
| **Home** | Live overview: world/finance news, stock watchlist, currency pair (any two, default USD/IDR), crypto tickers |
| **Statistics** | Order book, per-symbol analysis, quant prediction methods (SMA/EMA crossover, RSI, Bollinger, momentum, later ML) |
| **Learning** | History of predictions we made vs. what actually happened — a feedback loop for building better models over time |

Selling points: **real-time**, **good analytics**, **excellent UX**.

## 2. System diagram

```
                    ┌──────────────────────────────────────────────┐
                    │                salt-bread-quant (Rust/axum)  │
 Binance WS ──────▶ │  sources/          hub            api        │
 Finnhub WS/REST ─▶ │  ┌──────────┐   ┌─────────┐   ┌───────────┐  │      ┌────────────────────┐
 Forex REST ──────▶ │  │ adapters │──▶│broadcast│──▶│ /ws       │──┼────▶ │ sourdough-milk-    │
 RSS feeds ───────▶ │  │ (tasks)  │   │ channel │   │ /api/*    │  │      │ quant (React/Vite) │
                    │  └──────────┘   └────┬────┘   └───────────┘  │      └────────────────────┘
                    │                      ▼                       │
                    │               snapshot cache                 │
                    │            (latest state, DashMap)           │
                    └──────────────────────────────────────────────┘
```

- Each **source adapter** runs as an independent tokio task (WebSocket ingest or REST poller) and publishes normalized events into one **broadcast hub**.
- The **snapshot cache** keeps the latest value per topic so a client connecting at any moment immediately gets full state, then live deltas.
- The **chart workspace** (`src/market/`) works the other way round: clients ask on `/ws/market` for the markets they look at, and one upstream subscription is shared by all who watch the same thing and closed after the last.
- Clients hold **one WebSocket** to the backend; the backend multiplexes all upstream feeds. Adding a source never changes the frontend contract.

## 3. Source groups

Sources are grouped by role and configured by environment variables — swapping or adding a provider is config + one adapter file, never an API change.

| Group | Role | Milestone-1 providers | Real-time mechanism |
|---|---|---|---|
| `MARKET_SOURCE` | Exchange-direct market data (crypto now; order books in M2) | Binance WebSocket (keyless) | true streaming, ms-latency |
| `FINANCIAL_SOURCE` | Stocks, commodities & forex | Finnhub (free key, US stocks WS + REST), Yahoo Finance (keyless — IDX/IHSG: `^JKSE`, `.JK` tickers, plus commodities/metals: gold `XAUUSD`→`GC=F`, silver, oil), er-api (keyless forex), TwelveData (optional key, faster forex) | WS for US stocks; polling for IDX, commodities & forex |
| `NEWS_SOURCE` | World / economy / market news | RSS: CNBC, MarketWatch, CoinDesk, Investing.com (all keyless) | polling (60s), pushed to clients on change |

Planned groups (later milestones): `MACRO_SOURCE` (economic calendar, rates, CPI releases), `SENTIMENT_SOURCE` (news NLP scores, fear/greed), `REFERENCE_SOURCE` (symbol metadata, trading hours).

### Normalized event envelope

Every message on the hub (and on the client WebSocket) is:

```json
{
  "group": "MARKET_SOURCE",
  "source": "binance",
  "kind": "ticker | trade | forex | news | stock",
  "symbol": "BTCUSDT",
  "ts": 1755400000000,
  "data": { }
}
```

## 4. Backend layout (salt-bread-quant)

```
src/
  main.rs        bootstrap: config → hub → spawn sources → serve axum
  config.rs      env-driven settings (symbols, keys, intervals, source toggles)
  hub.rs         broadcast channel + snapshot cache
  model.rs       envelope + typed payloads (Ticker, ForexRate, NewsItem, StockQuote)
  api.rs         REST: /api/health /api/snapshot /api/news /api/forex /api/symbols
  ws.rs          client WebSocket endpoint (initial snapshot + live stream)
  indicators.rs  SMA/EMA/RSI/MACD/Bollinger, shared by screener and alerts
  screener.rs    technical rating of a list of markets
  alerts.rs      alerts engine: conditions, drawn lines, log; one task over the streams
  workspace.rs   JSON documents and alerts, in Postgres or an atomically written file
  orders.rs      paper limit/stop orders and their fill loop
  market/        the chart workspace's market data (docs/market-api.md)
    id.rs        EXCHANGE:CODE ids, Yahoo suffixes, hours and currencies
    interval.rs  bar sizes and how one is built from smaller ones
    session.rs   a future's regular hours, a stock's extended ones
    bars.rs      any interval, paged back to the first bar
    upstream.rs  the one HTTP client: per-host limits and cooldowns
    proxy.rs     MARKET_PROXY, for both REST and WebSockets
    cache.rs     short-lived answers; the same question at once is asked once
    binance.rs bybit.rs okx.rs gate.rs mexc.rs bitget.rs yahoo.rs   one adapter each
    mux.rs       one WebSocket per exchange endpoint, shared by its channels
    stream.rs    who watches what: feeders, REST while a WebSocket is down
    book.rs      an order book kept from a snapshot and its changes
    ws.rs routes.rs      /ws/market and /api/market/*
    quotes.rs info.rs search.rs news.rs heatmap.rs gex.rs footprint.rs liqs.rs liqmap.rs
    mock.rs      every market simulated, for MOCK_SOURCES=1
  sources/
    mod.rs       source registry, spawn-with-restart supervisor
    binance.rs   Binance combined-stream WebSocket (crypto tickers)
    finnhub.rs   Finnhub stock quotes (WS trades when key set, REST fallback)
    forex.rs     currency rates poller (Frankfurter keyless; TwelveData if key)
    rss.rs       RSS news poller, dedup by GUID
```

Key properties: every upstream connection auto-reconnects with exponential backoff; a dead source never takes the process down; all latency-sensitive paths are streaming, all others are short-interval polling.

## 5. Frontend layout (sourdough-milk-quant)

```
src/
  main.tsx / App.tsx      router + layout (sidebar with 3 menus)
  lib/ws.ts               single WebSocket client: auto-reconnect, snapshot replay, topic fan-out
  lib/api.ts              REST helpers
  state/store.ts          lightweight market store (React context + reducers)
  pages/Home.tsx          news feed · stock watchlist · currency pair picker · crypto tickers
  pages/Statistics.tsx    (M2) order book + indicator lab
  pages/Learning.tsx      (M3) prediction journal & outcomes
  components/             Ticker cards, sparklines, news list, pair picker
```

UX principles: dark, dense but calm layout; numbers never jump layout (tabular numerals); green/red deltas with direction flashes; skeleton loading; graceful "source offline" states; everything readable at a glance.

## 6. Real-time strategy

| Data | Path | Latency |
|---|---|---|
| Crypto | Binance WS → hub → client WS | ~100 ms |
| Stocks | Finnhub WS (key) → hub → client WS | ~1 s (free tier) |
| Forex | REST poll (TwelveData 15s / Frankfurter fallback) → hub | seconds–minutes |
| News | RSS poll 60 s → dedup → push | ≤ 60 s |

The client never polls: one WS connection, server pushes. REST exists for initial loads, SSR, and debugging.

## 7. Deployment

- **Docker**: multi-stage builds (Rust: builder → distroless-ish slim runtime; React: node build → nginx static).
- **docker-compose.yml** (in backend repo) runs the pair locally with one command.
- **Kubernetes-ready**: `k8s/` manifests (Deployment, Service, Ingress, ConfigMap/Secret for source keys). Stateless backend → horizontal scaling works because each pod maintains its own upstream feeds; later, a Redis pub/sub layer can dedupe upstream connections across pods.

## 8. Milestone roadmap

| Milestone | Scope |
|---|---|
| **M1 (this)** | Architecture, backend with 4 live sources, frontend shell + fully live Home, Docker, K8s skeleton |
| **M2** | Statistics: Binance depth (order book) live view, candlesticks, indicator engine (SMA/EMA/RSI/MACD/Bollinger), backtest-lite per symbol |
| **M3** | Learning: Postgres persistence, prediction journal (method, symbol, horizon, verdict), outcome tracking vs realized prices, accuracy dashboards |
| **Chart workspace** ✅ | Any market by one id, custom intervals, streams, footprint, liquidation map, options gamma, screener, heatmaps, server-side alerts, saved layouts, paper limit/stop orders ([docs/market-api.md](./docs/market-api.md)) |
| **M4** | Model lab: export Learning history as training data, walk-forward evaluation, first ML models (logistic/GBM), paper-trading loop |
| **M5** | Hardening: authn, Redis fan-out, K8s deploy with HPA, Grafana observability |

## 9. Configuration (.env)

```
# FINANCIAL_SOURCE
FINNHUB_API_KEY=            # free at finnhub.io — enables real-time US stock trades
TWELVEDATA_API_KEY=         # optional, free at twelvedata.com — faster forex
STOCK_SYMBOLS=AAPL,MSFT,NVDA,TSLA
IDX_SYMBOLS=^JKSE,BBCA.JK,BBRI.JK,TLKM.JK,ASII.JK
COMMODITY_SYMBOLS=XAUUSD    # gold; also XAGUSD, WTIUSD, BRENTUSD (keyless via Yahoo)
FOREX_PAIRS=USD/IDR,EUR/USD,USD/JPY
FOREX_POLL_SECS=15

# MARKET_SOURCE
CRYPTO_SYMBOLS=btcusdt,ethusdt,solusdt

# NEWS_SOURCE
NEWS_FEEDS=default          # or comma-separated RSS URLs
NEWS_POLL_SECS=60

# chart workspace without DATABASE_URL
WORKSPACE_FILE=./workspace.json

# server
PORT=8080
CORS_ORIGIN=http://localhost:5173
```
