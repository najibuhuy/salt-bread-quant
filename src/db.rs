use serde::{Deserialize, Serialize};
use sqlx::postgres::{PgPoolOptions, PgRow};
use sqlx::{PgPool, Row};

use crate::model::now_ms;

/// Optional Postgres persistence (M3). When `DATABASE_URL` is unset or the DB is
/// unreachable, the whole app still runs — every method simply no-ops. This keeps
/// `cargo run` working with zero infrastructure while enabling the Learning
/// prediction-journal when a database is available.
#[derive(Clone)]
pub struct Db {
    pool: Option<PgPool>,
}

/// Incoming prediction from the Statistics page (a call to be scored later).
#[derive(Debug, Deserialize)]
pub struct NewPrediction {
    pub symbol: String,
    pub group: String,
    pub method: String,
    /// "bull" | "bear" | "neutral"
    pub verdict: String,
    pub confidence: Option<f64>,
    pub price_at: f64,
    pub horizon_secs: i64,
    pub note: Option<String>,
}

/// A journaled prediction, including its outcome once resolved.
#[derive(Debug, Serialize)]
pub struct Prediction {
    pub id: i64,
    pub symbol: String,
    pub group: String,
    pub method: String,
    pub verdict: String,
    pub confidence: Option<f64>,
    pub price_at: f64,
    pub horizon_secs: i64,
    pub made_at: i64,
    pub resolve_at: i64,
    pub resolved: bool,
    pub price_after: Option<f64>,
    pub correct: Option<bool>,
    pub note: Option<String>,
}

impl Db {
    pub async fn connect(url: Option<&str>) -> Self {
        let Some(url) = url else {
            tracing::info!(
                "DATABASE_URL not set — persistence disabled (Statistics still works via on-demand history)"
            );
            return Self { pool: None };
        };
        match PgPoolOptions::new().max_connections(5).connect(url).await {
            Ok(pool) => match ensure_schema(&pool).await {
                Ok(()) => {
                    tracing::info!("connected to Postgres — prediction journal enabled");
                    Self { pool: Some(pool) }
                }
                Err(e) => {
                    tracing::warn!("db schema init failed: {e:#} — persistence disabled");
                    Self { pool: None }
                }
            },
            Err(e) => {
                tracing::warn!("Postgres connect failed ({e}) — persistence disabled");
                Self { pool: None }
            }
        }
    }

    pub fn enabled(&self) -> bool {
        self.pool.is_some()
    }

    /// Journal a new prediction; returns its id (None when persistence is off).
    pub async fn insert_prediction(&self, p: &NewPrediction) -> anyhow::Result<Option<i64>> {
        let Some(pool) = &self.pool else {
            return Ok(None);
        };
        let now = now_ms();
        let resolve_at = now + p.horizon_secs.max(0) * 1000;
        let row = sqlx::query(
            "INSERT INTO predictions
                (symbol, grp, method, verdict, confidence, price_at, horizon_secs, made_at, resolve_at, note)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)
             RETURNING id",
        )
        .bind(&p.symbol)
        .bind(&p.group)
        .bind(&p.method)
        .bind(&p.verdict)
        .bind(p.confidence)
        .bind(p.price_at)
        .bind(p.horizon_secs)
        .bind(now)
        .bind(resolve_at)
        .bind(&p.note)
        .fetch_one(pool)
        .await?;
        Ok(Some(row.try_get::<i64, _>("id")?))
    }

    pub async fn list_predictions(&self, limit: i64) -> anyhow::Result<Vec<Prediction>> {
        let Some(pool) = &self.pool else {
            return Ok(vec![]);
        };
        let rows = sqlx::query(PREDICTION_COLS)
            .bind(limit)
            .fetch_all(pool)
            .await?;
        rows.iter().map(row_to_prediction).collect()
    }

    /// Unresolved predictions whose horizon has elapsed (ready to be scored).
    pub async fn due_predictions(&self, now: i64) -> anyhow::Result<Vec<Prediction>> {
        let Some(pool) = &self.pool else {
            return Ok(vec![]);
        };
        let rows = sqlx::query(DUE_COLS).bind(now).fetch_all(pool).await?;
        rows.iter().map(row_to_prediction).collect()
    }

    /// Record the realized outcome of a prediction.
    pub async fn resolve_prediction(
        &self,
        id: i64,
        price_after: f64,
        correct: bool,
    ) -> anyhow::Result<()> {
        let Some(pool) = &self.pool else {
            return Ok(());
        };
        sqlx::query(
            "UPDATE predictions SET resolved = TRUE, price_after = $2, correct = $3 WHERE id = $1",
        )
        .bind(id)
        .bind(price_after)
        .bind(correct)
        .execute(pool)
        .await?;
        Ok(())
    }
}

const PREDICTION_COLS: &str = "SELECT id, symbol, grp, method, verdict, confidence, price_at, \
    horizon_secs, made_at, resolve_at, resolved, price_after, correct, note \
    FROM predictions ORDER BY made_at DESC LIMIT $1";

const DUE_COLS: &str = "SELECT id, symbol, grp, method, verdict, confidence, price_at, \
    horizon_secs, made_at, resolve_at, resolved, price_after, correct, note \
    FROM predictions WHERE resolved = FALSE AND resolve_at <= $1";

fn row_to_prediction(r: &PgRow) -> anyhow::Result<Prediction> {
    Ok(Prediction {
        id: r.try_get("id")?,
        symbol: r.try_get("symbol")?,
        group: r.try_get("grp")?,
        method: r.try_get("method")?,
        verdict: r.try_get("verdict")?,
        confidence: r.try_get("confidence")?,
        price_at: r.try_get("price_at")?,
        horizon_secs: r.try_get("horizon_secs")?,
        made_at: r.try_get("made_at")?,
        resolve_at: r.try_get("resolve_at")?,
        resolved: r.try_get("resolved")?,
        price_after: r.try_get("price_after")?,
        correct: r.try_get("correct")?,
        note: r.try_get("note")?,
    })
}

async fn ensure_schema(pool: &PgPool) -> anyhow::Result<()> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS predictions (
            id           BIGSERIAL PRIMARY KEY,
            symbol       TEXT NOT NULL,
            grp          TEXT NOT NULL,
            method       TEXT NOT NULL,
            verdict      TEXT NOT NULL,
            confidence   DOUBLE PRECISION,
            price_at     DOUBLE PRECISION NOT NULL,
            horizon_secs BIGINT NOT NULL,
            made_at      BIGINT NOT NULL,
            resolve_at   BIGINT NOT NULL,
            resolved     BOOLEAN NOT NULL DEFAULT FALSE,
            price_after  DOUBLE PRECISION,
            correct      BOOLEAN,
            note         TEXT
        )",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_predictions_unresolved ON predictions (resolved, resolve_at)",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS trade_ledger (
            id      BIGSERIAL PRIMARY KEY,
            kind    TEXT NOT NULL,
            amount  DOUBLE PRECISION NOT NULL,
            symbol  TEXT,
            grp     TEXT,
            qty     DOUBLE PRECISION,
            price   DOUBLE PRECISION,
            ts      BIGINT NOT NULL,
            note    TEXT
        )",
    )
    .execute(pool)
    .await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Paper-trading ledger — a LOCAL SIMULATED account. One table records cash moves
// (deposit/withdraw) and fills (buy/sell) with a signed cash `amount`, so
// cash = SUM(amount) and positions aggregate buys/sells per symbol.
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct Position {
    pub symbol: String,
    pub group: String,
    pub qty: f64,
    pub avg_cost: f64,
}

#[derive(Debug, Serialize)]
pub struct LedgerRow {
    pub id: i64,
    pub kind: String,
    pub amount: f64,
    pub symbol: Option<String>,
    pub group: Option<String>,
    pub qty: Option<f64>,
    pub price: Option<f64>,
    pub ts: i64,
    pub note: Option<String>,
}

impl Db {
    pub async fn trade_deposit(&self, amount: f64, note: Option<&str>) -> anyhow::Result<Option<i64>> {
        let Some(pool) = &self.pool else {
            return Ok(None);
        };
        let row = sqlx::query(
            "INSERT INTO trade_ledger (kind, amount, ts, note) VALUES ('deposit', $1, $2, $3) RETURNING id",
        )
        .bind(amount)
        .bind(now_ms())
        .bind(note)
        .fetch_one(pool)
        .await?;
        Ok(Some(row.try_get::<i64, _>("id")?))
    }

    /// Record a filled market order. `side` is "buy" | "sell"; the cash effect is signed.
    pub async fn trade_record(
        &self,
        symbol: &str,
        group: &str,
        side: &str,
        qty: f64,
        price: f64,
    ) -> anyhow::Result<Option<i64>> {
        let Some(pool) = &self.pool else {
            return Ok(None);
        };
        let amount = if side == "buy" { -(qty * price) } else { qty * price };
        let row = sqlx::query(
            "INSERT INTO trade_ledger (kind, amount, symbol, grp, qty, price, ts)
             VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id",
        )
        .bind(side)
        .bind(amount)
        .bind(symbol)
        .bind(group)
        .bind(qty)
        .bind(price)
        .bind(now_ms())
        .fetch_one(pool)
        .await?;
        Ok(Some(row.try_get::<i64, _>("id")?))
    }

    pub async fn trade_cash(&self) -> anyhow::Result<f64> {
        let Some(pool) = &self.pool else {
            return Ok(0.0);
        };
        let row = sqlx::query(
            "SELECT COALESCE(SUM(amount), 0)::DOUBLE PRECISION AS cash FROM trade_ledger",
        )
        .fetch_one(pool)
        .await?;
        Ok(row.try_get::<f64, _>("cash")?)
    }

    pub async fn trade_positions(&self) -> anyhow::Result<Vec<Position>> {
        let Some(pool) = &self.pool else {
            return Ok(vec![]);
        };
        let rows = sqlx::query(
            "SELECT symbol, grp,
                    SUM(CASE WHEN kind='buy' THEN qty WHEN kind='sell' THEN -qty ELSE 0 END)::DOUBLE PRECISION AS qty,
                    (SUM(CASE WHEN kind='buy' THEN qty*price ELSE 0 END)
                     / NULLIF(SUM(CASE WHEN kind='buy' THEN qty ELSE 0 END), 0))::DOUBLE PRECISION AS avg_cost
             FROM trade_ledger
             WHERE symbol IS NOT NULL
             GROUP BY symbol, grp
             HAVING SUM(CASE WHEN kind='buy' THEN qty WHEN kind='sell' THEN -qty ELSE 0 END) > 1e-9",
        )
        .fetch_all(pool)
        .await?;
        rows.iter()
            .map(|r| {
                Ok(Position {
                    symbol: r.try_get("symbol")?,
                    group: r.try_get::<Option<String>, _>("grp")?.unwrap_or_default(),
                    qty: r.try_get("qty")?,
                    avg_cost: r.try_get::<Option<f64>, _>("avg_cost")?.unwrap_or(0.0),
                })
            })
            .collect()
    }

    pub async fn trade_ledger(&self, limit: i64) -> anyhow::Result<Vec<LedgerRow>> {
        let Some(pool) = &self.pool else {
            return Ok(vec![]);
        };
        let rows = sqlx::query(
            "SELECT id, kind, amount, symbol, grp, qty, price, ts, note
             FROM trade_ledger ORDER BY ts DESC LIMIT $1",
        )
        .bind(limit)
        .fetch_all(pool)
        .await?;
        rows.iter()
            .map(|r| {
                Ok(LedgerRow {
                    id: r.try_get("id")?,
                    kind: r.try_get("kind")?,
                    amount: r.try_get("amount")?,
                    symbol: r.try_get("symbol")?,
                    group: r.try_get("grp")?,
                    qty: r.try_get("qty")?,
                    price: r.try_get("price")?,
                    ts: r.try_get("ts")?,
                    note: r.try_get("note")?,
                })
            })
            .collect()
    }
}
