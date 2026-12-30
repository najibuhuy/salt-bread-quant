# salt-bread-quant — real-time market data backend

Rust backend for the quant dashboard: ingests grouped real-time sources
(**MARKET_SOURCE**, **FINANCIAL_SOURCE**, **NEWS_SOURCE**) and fans them out to
clients over one WebSocket. Frontend lives in
[sourdough-milk-quant](https://github.com/najibuhuy/sourdough-milk-quant).

Full system design: [ARCHITECTURE.md](./ARCHITECTURE.md) ·
Where every number comes from: [DATA_FLOW.md](./DATA_FLOW.md) ·
The chart workspace's API: [docs/market-api.md](./docs/market-api.md)

## Quickstart

```bash
cp .env.example .env        # add FINNHUB_API_KEY for real-time stocks (free key)
cargo run
```

No internet or keys handy? Simulated data through the identical pipeline:

```bash
MOCK_SOURCES=1 cargo run
```

## Full stack with Docker

Clone both repos side by side, then from this repo:

```bash
docker compose up --build
# frontend: http://localhost:3000   backend: http://localhost:8080
```

## Endpoints

| Endpoint | What |
|---|---|
| `GET /ws` | WebSocket: full snapshot on connect, then every live event |
| `GET /api/health` | Status + active source-group configuration |
| `GET /api/snapshot` | Latest state of all instruments + buffered news |
| `GET /api/news` | Buffered news items |
| `GET /api/forex?base=USD&quote=IDR` | Rate for ANY currency pair (5-min cache) |
| `GET /api/currencies` | Supported currency codes |
| `GET /api/history?symbol=BTCUSDT&group=crypto` | OHLC candles (Yahoo-backed, any instrument class) for the Statistics page |
| `GET /api/predictions` | Journaled predictions + outcomes (Learning page) |
| `POST /api/predictions` | Save a prediction to score later (requires `DATABASE_URL`) |
| `GET /api/market/{search,info,bars,quotes,extended,news,depth,perp,oi,footprint,liqmap,gex}` | One API for crypto exchanges, stocks, indices, currencies and futures, by `EXCHANGE:CODE`; bars of any size, paged back to the first |
| `GET /api/market/export.csv` | The same bars as CSV |
| `GET /ws/market` | WebSocket: subscribe to bars, depth, the whole book, trades, liquidations and quotes of any market |
| `POST /api/screener` · `GET /api/heatmap?board=` | Technical rating of a list of markets · market maps (US, IDX, crypto, …) |
| `/api/workspace/{kind}/{id}` | Layouts, drawings, watchlists…: JSON documents (Postgres, else a file) |
| `/api/alerts` · `GET /api/alerts/log` | Price, indicator and drawn-line alerts, checked by the server and pushed on `/ws` |
| `/api/trade/orders` | Limit and stop orders with take-profit/stop-loss for the paper account (requires `DATABASE_URL`) |
| `GET /api/quant/catalogue` · `POST /api/quant/{area}/{name}` | Quant Lab: backtests, portfolio, pricing, statistics and valuation |

The rows from `/api/market` to `/api/trade/orders` are specified in
[docs/market-api.md](./docs/market-api.md), and Quant Lab in
[docs/quant-lab.md](./docs/quant-lab.md). The screener's columns are explained in
[docs/screener-indicators.md](./docs/screener-indicators.md).
There is no login and CORS is open: run it on a network you trust.

Every WS message is a normalized envelope:

```json
{ "group": "MARKET_SOURCE", "source": "binance", "kind": "ticker",
  "symbol": "BTCUSDT", "ts": 1755400000000, "data": { "price": 100000.0, "change_pct": 1.2 } }
```

## Sources

| Group | Provider | Needs key | Latency |
|---|---|---|---|
| MARKET_SOURCE | Binance WebSocket | no | real-time |
| FINANCIAL_SOURCE | Finnhub (stocks) | free key | real-time |
| FINANCIAL_SOURCE | stooq (stocks fallback) | no | delayed |
| FINANCIAL_SOURCE | Yahoo Finance (IDX/IHSG: ^JKSE, .JK tickers) | no | delayed |
| FINANCIAL_SOURCE | Yahoo Finance (commodities: gold XAUUSD→GC=F, silver, oil) | no | delayed |
| FINANCIAL_SOURCE | TwelveData (forex) | free key (optional) | ~15 s |
| FINANCIAL_SOURCE | open.er-api.com (forex fallback) | no | ~hourly |
| NEWS_SOURCE | RSS (MarketWatch, CNBC, CoinDesk) | no | ≤ 60 s |
| chart workspace | Binance, Bybit, OKX (WebSocket); Gate, MEXC, Bitget (polled) | no | real-time · 2 s |
| chart workspace | Yahoo Finance (stocks, indices, FX, futures) | no | polled, mostly delayed |
| chart workspace | TradingView scanner (heatmaps), Deribit (options) | no | ~1 min |

Some networks block exchanges (Binance perpetuals, Bybit, OKX, Bitget, MEXC and
Deribit in some countries): their markets answer an error that says so and the rest
go on. With `MARKET_PROXY=http://[user:pass@]host:port` (HTTP proxies only) the whole
chart workspace goes through a proxy instead; when it is empty, `HTTPS_PROXY` is followed.

Adding a provider = one adapter file in `src/sources/` + config. The envelope
contract never changes.

## Tests

```bash
cargo test                                   # offline
LIVE_TESTS=1 cargo test live_ -- --nocapture # against the exchanges
TEST_DATABASE_URL=postgres://… cargo test    # empties the tables of that database
```

## Third-party work

The chart workspace follows [OpenBar](https://github.com/margbug01/OpenBar) (MIT), and
its liquidation code order-flow-screener (Apache-2.0): see [`licenses/`](./licenses).

Quant Lab takes its list of features from
[FinceptTerminal](https://github.com/Fincept-Corporation/FinceptTerminal) (AGPL-3.0),
and none of its code: see [docs/quant-lab.md](./docs/quant-lab.md#finceptterminal).

## Kubernetes

Manifests in [`k8s/`](./k8s): namespace, config, secret template, deployments,
services, ingress.

```bash
kubectl apply -f k8s/namespace.yaml -f k8s/configmap.yaml
cp k8s/secret.example.yaml k8s/secret.yaml   # fill in keys (gitignored)
kubectl apply -f k8s/secret.yaml -f k8s/backend.yaml -f k8s/frontend.yaml -f k8s/ingress.yaml
```

## Roadmap

M1 foundation + live Home ✅ → M2 order book & indicators → M3 Learning journal
(Postgres) → M4 model lab → M5 hardening (auth, Redis fan-out, observability).
Details in [ARCHITECTURE.md](./ARCHITECTURE.md#8-milestone-roadmap).
