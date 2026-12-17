//! Property tests (v1.0, block 2): FIFO costing + Decimal invariants.
//!
//! NOTE — why the `#[path]` modules below: meta-erp is a binary
//! crate (no lib target), so an integration test cannot `use
//! meta_erp::...`. The engine modules needed here only reference
//! each other through `crate::`, so they are re-declared from their
//! source files and compiled into this test crate. The closure is
//! self-contained: error, metadata, i18n, values, db, fifo.
//! (`values` calls `crate::i18n::t` for its localized error messages,
//! and `i18n` keeps its own `esc`, so it needs no `ui` module.)
//!
//! The pool here is `sqlx::Any` (same as the engine since block 2),
//! pointed at an in-memory SQLite database — `install_default_drivers`
//! must run before connecting, and `max_connections(1)` is
//! load-bearing (see `fifo_pool`).

#[path = "../src/error.rs"]
mod error;
#[path = "../src/metadata.rs"]
mod metadata;
// `values.rs` formats its validation errors with `crate::i18n::t`;
// only `t` (and the embedded locales) is exercised here, so the other
// i18n helpers are allowed to stay unused in this test crate.
#[path = "../src/i18n.rs"]
#[allow(dead_code)]
mod i18n;
#[path = "../src/values.rs"]
mod values;
#[path = "../src/db.rs"]
mod db;
#[path = "../src/fifo.rs"]
mod fifo;

use std::str::FromStr;

use proptest::prelude::*;
use rust_decimal::Decimal;
use sqlx::any::AnyPoolOptions;

/// Minimal schema for the FIFO test: one product catalog, one
/// warehouse catalog, one FIFO stock register. Built through the
/// real YAML parser, so a malformed fixture fails here, not later.
const FIFO_SCHEMA_YAML: &str = r#"
catalogs:
  - name: products
    label: Products
    fields:
      - { name: name, type: string }
  - name: warehouses
    label: Warehouses
    fields:
      - { name: name, type: string }
registers:
  - name: stock
    label: Stock
    costing: fifo
    dimensions:
      - { name: product, type: reference, ref: products }
      - { name: warehouse, type: reference, ref: warehouses }
    resources:
      - { name: quantity, type: number }
"#;

/// A fresh in-memory pool with the FIFO schema initialized.
/// `max_connections(1)` is load-bearing: every connection to
/// `sqlite::memory:` is a DIFFERENT empty database, so a pool with
/// more than one connection would lose the tables between calls.
async fn fifo_pool() -> db::AnyPool {
    sqlx::any::install_default_drivers();
    let pool = AnyPoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("in-memory pool");
    let schema = metadata::parse_schema(FIFO_SCHEMA_YAML).expect("fixture schema parses");
    db::init_from_schema(&pool, &schema)
        .await
        .expect("init_from_schema on fixture schema");
    pool
}

/// Run one FIFO case: create the batches, consume `consume` units,
/// and check the three invariants.
async fn run_fifo_case(batches: &[(u32, u32)], consume: u32) {
    let pool = fifo_pool().await;
    let mut initial = Decimal::ZERO;
    for (i, (qty, cost_cents)) in batches.iter().enumerate() {
        let quantity = Decimal::from(*qty);
        let unit_cost = Decimal::new(*cost_cents as i64, 2);
        initial += quantity;
        fifo::create_batch(
            &pool,
            "stock",
            "prod-1",
            "wh-1",
            quantity,
            unit_cost,
            ("goods_receipt", &format!("doc-{i}")),
            "2026-01-01T00:00:00Z",
            None,
            None,
        )
        .await
        .expect("create_batch");
    }

    // Expected FIFO cost, computed independently in Rust: oldest
    // batches first (no expiry dates, so insertion order), taking
    // min(remaining, batch qty) at each batch's unit cost.
    let mut expected_cogs = Decimal::ZERO;
    let mut left_to_consume = Decimal::from(consume);
    for (qty, cost_cents) in batches {
        if left_to_consume.is_zero() {
            break;
        }
        let take = left_to_consume.min(Decimal::from(*qty));
        expected_cogs += take * Decimal::new(*cost_cents as i64, 2);
        left_to_consume -= take;
    }

    let mut tx = pool.begin().await.expect("begin");
    let cogs = fifo::consume_fifo(
        &mut tx,
        "stock",
        "prod-1",
        "wh-1",
        Decimal::from(consume),
        ("sales_invoice", "sale-1"),
    )
    .await
    .expect("consume_fifo");
    tx.commit().await.expect("commit");

    // (a) The engine's reported COGS matches the independent FIFO
    // computation — this also proves the consumption took the oldest
    // batches first (a LIFO engine would report a different cost
    // whenever the batch prices differ).
    assert_eq!(cogs, expected_cogs, "COGS for batches {batches:?} consuming {consume}");

    // (b) Total consumed == requested, from the batches themselves.
    // Quantities are stored as exact decimal TEXT, so they are read
    // back as strings and summed as Decimals (never via f64/REAL).
    let quantities: Vec<String> =
        sqlx::query_scalar("SELECT quantity FROM _batches")
            .fetch_all(&pool)
            .await
            .expect("batch quantities");
    let mut remaining = Decimal::ZERO;
    let mut min_qty: Option<Decimal> = None;
    for q in &quantities {
        let qty = Decimal::from_str(q).unwrap_or(Decimal::ZERO);
        remaining += qty;
        min_qty = Some(match min_qty {
            None => qty,
            Some(m) => m.min(qty),
        });
    }
    let consumed = initial - remaining;
    assert_eq!(consumed, Decimal::from(consume), "consumed != requested");

    // (c) No batch goes negative, and remaining + consumed == initial.
    assert!(
        min_qty.map(|m| m >= Decimal::ZERO).unwrap_or(true),
        "a batch went negative: {min_qty:?}"
    );
    assert_eq!(remaining + consumed, initial, "remaining + consumed != initial");
}

proptest! {
    /// FIFO property: for arbitrary priced batches and any consume
    /// amount up to the total stock, consumption is exact, never
    /// negative, and costed oldest-first.
    #[test]
    fn fifo_consumption_is_exact((batches, consume) in
        prop::collection::vec((1u32..=50, 1u32..=100_00), 1..=4)
            .prop_flat_map(|batches| {
                let total: u32 = batches.iter().map(|(q, _)| q).sum();
                (Just(batches), 0..=total)
            })
    ) {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(run_fifo_case(&batches, consume));
    }

    /// Decimal property: mantissa + scale round-trips through text,
    /// addition commutes, and multiplying by 1 is the identity.
    #[test]
    fn decimal_roundtrip_and_add_commutes(
        m in any::<i64>(),
        scale in 0u32..=6u32,
        a in any::<i64>(),
        b in any::<i64>(),
    ) {
        let d = Decimal::new(m, scale);
        prop_assert_eq!(Decimal::from_str(&d.to_string()).unwrap(), d);
        let (x, y) = (Decimal::new(a, 2), Decimal::new(b, 2));
        prop_assert_eq!(x + y, y + x);
        prop_assert_eq!(x * Decimal::ONE, x);
    }
}

/// Regression case (step 9.1): 0.1 * 3 is exactly 0.3 — the Decimal
/// engine exists so this never becomes 0.30000000000000004.
#[test]
fn decimal_tenth_times_three_is_three_tenths() {
    let got = Decimal::from_str("0.1").unwrap() * Decimal::from(3);
    assert_eq!(got, Decimal::from_str("0.3").unwrap());
}
