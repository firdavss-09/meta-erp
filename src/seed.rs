//! Step 6.1 — `--seed`: demo data for an empty database.
//!
//! A new user who downloads the release should see numbers on the
//! Dashboard the moment they open the browser — not empty tables.
//! Runs only when the database has zero rows in every table from the
//! schema, and only for the main shop schema (products / clients /
//! warehouses + goods_receipt / sales_invoice). Other configs (examples/)
//! are left alone. Running `--seed` twice is safe: the second run sees
//! a non-empty database and does nothing.

use std::sync::Arc;

use crate::db;
use crate::metadata::{EntityDef, Schema};
use rust_decimal::Decimal;

use crate::values::DynValue;

/// Seed the database if it is empty. Returns true when demo data was created.
pub async fn seed_if_empty(
    pool: &crate::db::AnyPool,
    schema: &Arc<Schema>,
    scripts_dir: &std::path::Path,
    plugins: &Arc<crate::plugins::PluginSet>,
) -> anyhow::Result<bool> {
    let has = |name: &str| crate::metadata::resolve_entity(schema, name).is_some();
    if !(has("products")
        && has("clients")
        && has("warehouses")
        && has("goods_receipt")
        && has("sales_invoice"))
    {
        tracing::info!("--seed: this schema has no shop entities, skipping");
        return Ok(false);
    }

    // Empty = zero rows in every table the schema defines.
    let mut total = 0i64;
    for table in schema_tables(schema) {
        let n: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {}", table))
            .fetch_one(pool)
            .await?;
        total += n;
    }
    if total > 0 {
        tracing::info!("--seed: database is not empty ({} rows), skipping", total);
        return Ok(false);
    }

    tracing::info!("--seed: empty database, creating demo data…");

    let products = entity(schema, "products");
    let clients = entity(schema, "clients");
    let warehouses = entity(schema, "warehouses");

    // 6 products.
    let mut product_ids = vec![];
    for (code, name, price) in [
        ("P-001", "Laptop", 1200.0),
        ("P-002", "Monitor 27\"", 350.0),
        ("P-003", "Keyboard", 45.0),
        ("P-004", "Mouse", 25.0),
        ("P-005", "Headphones", 80.0),
        ("P-006", "Webcam", 60.0),
    ] {
        let id = uuid::Uuid::new_v4().to_string();
        db::insert_row(
            pool,
            &products,
            &id,
            &[
                ("code".to_string(), DynValue::Text(code.to_string())),
                ("name".to_string(), DynValue::Text(name.to_string())),
                ("price".to_string(), DynValue::Dec(Decimal::from(price as i64))),
            ],
            None,
        )
        .await?;
        product_ids.push(id);
    }

    // 2 warehouses.
    let mut warehouse_ids = vec![];
    for name in ["Main", "Branch"] {
        let id = uuid::Uuid::new_v4().to_string();
        db::insert_row(
            pool,
            &warehouses,
            &id,
            &[("name".to_string(), DynValue::Text(name.to_string()))],
            None,
        )
        .await?;
        warehouse_ids.push(id);
    }

    // 3 clients.
    let mut client_ids = vec![];
    for (name, phone) in [
        ("ACME Corp", "+998 90 111 11 11"),
        ("Globex Ltd", "+998 90 222 22 22"),
        ("Initech LLC", "+998 90 333 33 33"),
    ] {
        let id = uuid::Uuid::new_v4().to_string();
        db::insert_row(
            pool,
            &clients,
            &id,
            &[
                ("name".to_string(), DynValue::Text(name.to_string())),
                ("phone".to_string(), DynValue::Text(phone.to_string())),
            ],
            None,
        )
        .await?;
        client_ids.push(id);
    }

    let receipt = entity(schema, "goods_receipt");
    let invoice = entity(schema, "sales_invoice");

    // Goods receipt (posted): 10 laptops, 15 monitors, 20 keyboards,
    // 25 mice, 12 headphones, 8 webcams into Main from ACME.
    let receipt_id = uuid::Uuid::new_v4().to_string();
    db::insert_row(
        pool,
        &receipt,
        &receipt_id,
        &[
            (
                "warehouse".to_string(),
                DynValue::Text(warehouse_ids[0].clone()),
            ),
            (
                "supplier".to_string(),
                DynValue::Text(client_ids[0].clone()),
            ),
        ],
        None,
    )
    .await?;
    for (i, (product, qty, price)) in [
        (product_ids[0].clone(), 10.0, 1200.0),
        (product_ids[1].clone(), 15.0, 350.0),
        (product_ids[2].clone(), 20.0, 45.0),
        (product_ids[3].clone(), 25.0, 25.0),
        (product_ids[4].clone(), 12.0, 80.0),
        (product_ids[5].clone(), 8.0, 60.0),
    ]
    .into_iter()
    .enumerate()
    {
        db::insert_line(
            pool,
            &receipt,
            &receipt_id,
            i as i64,
            &[
                ("product".to_string(), DynValue::Text(product)),
                ("quantity".to_string(), DynValue::Dec(Decimal::from(qty as i64))),
                ("price".to_string(), DynValue::Dec(Decimal::from(price as i64))),
            ],
        )
        .await?;
    }
    crate::posting::post_document(pool, schema, scripts_dir, plugins, "goods_receipt", &receipt_id)
        .await?;

    // Sales invoice (posted): 2 laptops, 3 monitors, 5 keyboards to Globex.
    let invoice_id = uuid::Uuid::new_v4().to_string();
    db::insert_row(
        pool,
        &invoice,
        &invoice_id,
        &[
            (
                "warehouse".to_string(),
                DynValue::Text(warehouse_ids[0].clone()),
            ),
            ("client".to_string(), DynValue::Text(client_ids[1].clone())),
        ],
        None,
    )
    .await?;
    for (i, (product, qty, price)) in [
        (product_ids[0].clone(), 2.0, 1500.0),
        (product_ids[1].clone(), 3.0, 420.0),
        (product_ids[2].clone(), 5.0, 60.0),
    ]
    .into_iter()
    .enumerate()
    {
        db::insert_line(
            pool,
            &invoice,
            &invoice_id,
            i as i64,
            &[
                ("product".to_string(), DynValue::Text(product)),
                ("quantity".to_string(), DynValue::Dec(Decimal::from(qty as i64))),
                ("price".to_string(), DynValue::Dec(Decimal::from(price as i64))),
            ],
        )
        .await?;
    }
    crate::posting::post_document(pool, schema, scripts_dir, plugins, "sales_invoice", &invoice_id)
        .await?;

    // Resulting balances: Laptop 8, Monitor 12, Keyboard 15, Mouse 25,
    // Headphones 12, Webcam 8.
    tracing::info!("--seed: demo data created (6 products, 2 warehouses, 3 clients, 2 posted documents)");
    Ok(true)
}

fn entity(schema: &Schema, name: &str) -> EntityDef {
    crate::metadata::resolve_entity(schema, name)
        .unwrap_or_else(|| panic!("seed entity '{}' missing from schema", name))
}

/// Every table the schema defines (catalogs, documents + lines, registers).
fn schema_tables(schema: &Schema) -> Vec<String> {
    let mut tables = vec![];
    for c in &schema.catalogs {
        tables.push(format!("catalog_{}", c.name));
    }
    for d in &schema.documents {
        tables.push(format!("document_{}", d.name));
        tables.push(format!("document_{}_lines", d.name));
    }
    for r in &schema.registers {
        tables.push(format!("register_{}", r.name));
    }
    tables
}
