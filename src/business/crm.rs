use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct LeadUpsert {
    pub business_key: String,
    pub phone_e164: String,
    pub name: Option<String>,
    pub surname: Option<String>,
    pub source: Option<String>,
    pub occurred_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct MessageRecord {
    pub message_id: String,
    pub business_key: String,
    pub channel: String,
    pub phone_e164: String,
    pub direction: String,
    pub body: String,
    pub occurred_at: DateTime<Utc>,
    pub intent: Option<String>,
    pub priority: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ReservationUpsert {
    pub business_key: String,
    pub phone_e164: String,
    pub name: Option<String>,
    pub surname: Option<String>,
    pub reserved_at: DateTime<Utc>,
    pub check_in: Option<String>,
    pub check_out: Option<String>,
    pub source: Option<String>,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct CustomerSearchRow {
    pub customer_id: String,
    pub phone_e164: String,
    pub name: Option<String>,
    pub surname: Option<String>,
    pub reservation_count: u32,
    pub first_reservation_at: Option<String>,
    pub last_reservation_at: Option<String>,
    pub last_seen_at: Option<String>,
}

fn crm_db_path(workspace_dir: &Path) -> PathBuf {
    workspace_dir.join("business").join("crm.db")
}

fn normalize_name(value: &str) -> String {
    value
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == ' ' {
                ch
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn open_crm_db(workspace_dir: &Path) -> Result<Connection> {
    let db_path = crm_db_path(workspace_dir);
    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create CRM dir at {}", parent.display()))?;
    }
    let conn = Connection::open(&db_path)
        .with_context(|| format!("Failed to open CRM db at {}", db_path.display()))?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA foreign_keys=ON;

         CREATE TABLE IF NOT EXISTS leads (
           lead_id TEXT PRIMARY KEY,
           business_key TEXT NOT NULL,
           phone_e164 TEXT NOT NULL,
           name TEXT,
           surname TEXT,
           name_normalized TEXT,
           surname_normalized TEXT,
           source TEXT,
           created_at TEXT NOT NULL,
           last_seen_at TEXT NOT NULL,
           UNIQUE(business_key, phone_e164)
         );

         CREATE TABLE IF NOT EXISTS customers (
           customer_id TEXT PRIMARY KEY,
           business_key TEXT NOT NULL,
           phone_e164 TEXT NOT NULL,
           name TEXT,
           surname TEXT,
           name_normalized TEXT,
           surname_normalized TEXT,
           first_reservation_at TEXT,
           last_reservation_at TEXT,
           reservation_count INTEGER NOT NULL DEFAULT 0,
           created_at TEXT NOT NULL,
           updated_at TEXT NOT NULL,
           UNIQUE(business_key, phone_e164)
         );

         CREATE TABLE IF NOT EXISTS reservations (
           reservation_id TEXT PRIMARY KEY,
           business_key TEXT NOT NULL,
           customer_id TEXT,
           phone_e164 TEXT NOT NULL,
           name TEXT,
           surname TEXT,
           check_in TEXT,
           check_out TEXT,
           source TEXT,
           notes TEXT,
           reserved_at TEXT NOT NULL
         );

         CREATE TABLE IF NOT EXISTS messages (
           message_id TEXT PRIMARY KEY,
           business_key TEXT NOT NULL,
           channel TEXT NOT NULL,
           phone_e164 TEXT NOT NULL,
           direction TEXT NOT NULL,
           body TEXT NOT NULL,
           intent TEXT,
           priority TEXT,
           occurred_at TEXT NOT NULL
         );

         CREATE INDEX IF NOT EXISTS idx_customers_phone ON customers (business_key, phone_e164);
         CREATE INDEX IF NOT EXISTS idx_customers_name ON customers (business_key, name_normalized, surname_normalized);
         CREATE INDEX IF NOT EXISTS idx_messages_thread ON messages (business_key, channel, phone_e164, occurred_at);
         CREATE INDEX IF NOT EXISTS idx_reservations_phone ON reservations (business_key, phone_e164, reserved_at);
        ",
    )
    .context("Failed to initialize CRM schema")?;
    Ok(conn)
}

pub fn upsert_lead(workspace_dir: &Path, input: LeadUpsert) -> Result<()> {
    let conn = open_crm_db(workspace_dir)?;
    let lead_id = format!("lead_{}", Uuid::new_v4().simple());
    let name_norm = input.name.as_deref().map(normalize_name);
    let surname_norm = input.surname.as_deref().map(normalize_name);
    let ts = input.occurred_at.to_rfc3339();

    conn.execute(
        "INSERT INTO leads (
            lead_id, business_key, phone_e164, name, surname, name_normalized, surname_normalized, source, created_at, last_seen_at
          ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)
          ON CONFLICT(business_key, phone_e164) DO UPDATE SET
            name = COALESCE(excluded.name, leads.name),
            surname = COALESCE(excluded.surname, leads.surname),
            name_normalized = COALESCE(excluded.name_normalized, leads.name_normalized),
            surname_normalized = COALESCE(excluded.surname_normalized, leads.surname_normalized),
            source = COALESCE(excluded.source, leads.source),
            last_seen_at = excluded.last_seen_at",
        params![
            lead_id,
            input.business_key,
            input.phone_e164,
            input.name,
            input.surname,
            name_norm,
            surname_norm,
            input.source,
            ts,
        ],
    )
    .context("Failed to upsert lead")?;
    Ok(())
}

pub fn record_message(workspace_dir: &Path, input: MessageRecord) -> Result<()> {
    let conn = open_crm_db(workspace_dir)?;
    conn.execute(
        "INSERT OR REPLACE INTO messages (
           message_id, business_key, channel, phone_e164, direction, body, intent, priority, occurred_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            input.message_id,
            input.business_key,
            input.channel,
            input.phone_e164,
            input.direction,
            input.body,
            input.intent,
            input.priority,
            input.occurred_at.to_rfc3339(),
        ],
    )
    .context("Failed to record CRM message")?;
    Ok(())
}

pub fn upsert_customer_and_reservation(
    workspace_dir: &Path,
    input: ReservationUpsert,
) -> Result<String> {
    let mut conn = open_crm_db(workspace_dir)?;
    let tx = conn
        .transaction()
        .context("Failed to begin CRM transaction")?;

    let now = input.reserved_at.to_rfc3339();
    let name_norm = input.name.as_deref().map(normalize_name);
    let surname_norm = input.surname.as_deref().map(normalize_name);

    let customer_id = tx
        .query_row(
            "SELECT customer_id FROM customers WHERE business_key = ?1 AND phone_e164 = ?2 LIMIT 1",
            params![input.business_key, input.phone_e164],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .context("Failed to lookup existing customer")?
        .unwrap_or_else(|| format!("cust_{}", Uuid::new_v4().simple()));

    tx.execute(
        "INSERT INTO customers (
           customer_id, business_key, phone_e164, name, surname, name_normalized, surname_normalized,
           first_reservation_at, last_reservation_at, reservation_count, created_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, 1, ?8, ?8)
         ON CONFLICT(business_key, phone_e164) DO UPDATE SET
           name = COALESCE(excluded.name, customers.name),
           surname = COALESCE(excluded.surname, customers.surname),
           name_normalized = COALESCE(excluded.name_normalized, customers.name_normalized),
           surname_normalized = COALESCE(excluded.surname_normalized, customers.surname_normalized),
           last_reservation_at = excluded.last_reservation_at,
           reservation_count = customers.reservation_count + 1,
           updated_at = excluded.updated_at",
        params![
            customer_id,
            input.business_key,
            input.phone_e164,
            input.name,
            input.surname,
            name_norm,
            surname_norm,
            now,
        ],
    )
    .context("Failed to upsert customer")?;

    let reservation_id = format!("res_{}", Uuid::new_v4().simple());
    tx.execute(
        "INSERT INTO reservations (
            reservation_id, business_key, customer_id, phone_e164, name, surname,
            check_in, check_out, source, notes, reserved_at
          ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            reservation_id,
            input.business_key,
            customer_id,
            input.phone_e164,
            input.name,
            input.surname,
            input.check_in,
            input.check_out,
            input.source,
            input.notes,
            now,
        ],
    )
    .context("Failed to insert reservation")?;

    tx.commit().context("Failed to commit CRM transaction")?;
    Ok(reservation_id)
}

pub fn search_customers(
    workspace_dir: &Path,
    business_key: &str,
    query: Option<&str>,
    phone: Option<&str>,
    limit: usize,
) -> Result<Vec<CustomerSearchRow>> {
    let conn = open_crm_db(workspace_dir)?;
    let limit = limit.clamp(1, 200) as i64;

    let q_norm = query.map(normalize_name).filter(|v| !v.is_empty());
    let phone = phone.map(str::trim).filter(|v| !v.is_empty());

    let mut stmt = conn.prepare(
        "SELECT customer_id, phone_e164, name, surname, reservation_count,
                first_reservation_at, last_reservation_at, updated_at
         FROM customers
         WHERE business_key = ?1
           AND (?2 IS NULL OR phone_e164 LIKE ?2)
           AND (
             ?3 IS NULL
             OR name_normalized LIKE ?3
             OR surname_normalized LIKE ?3
             OR (name_normalized || ' ' || surname_normalized) LIKE ?3
           )
         ORDER BY last_reservation_at DESC, updated_at DESC
         LIMIT ?4",
    )?;

    let phone_like = phone.map(|p| format!("%{}%", p));
    let q_like = q_norm.map(|q| format!("%{}%", q));

    let rows = stmt.query_map(params![business_key, phone_like, q_like, limit], |row| {
        let reservation_count = row.get::<_, i64>(4)?;
        Ok(CustomerSearchRow {
            customer_id: row.get(0)?,
            phone_e164: row.get(1)?,
            name: row.get(2)?,
            surname: row.get(3)?,
            reservation_count: u32::try_from(reservation_count).unwrap_or(u32::MAX),
            first_reservation_at: row.get(5)?,
            last_reservation_at: row.get(6)?,
            last_seen_at: row.get(7)?,
        })
    })?;

    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn crm_search_uses_phone_and_name() {
        let tmp = TempDir::new().unwrap();
        let workspace = tmp.path();

        upsert_lead(
            workspace,
            LeadUpsert {
                business_key: "biz_a".into(),
                phone_e164: "+905555000001".into(),
                name: Some("Baran".into()),
                surname: Some("Kaya".into()),
                source: Some("whatsapp".into()),
                occurred_at: Utc::now(),
            },
        )
        .unwrap();

        upsert_customer_and_reservation(
            workspace,
            ReservationUpsert {
                business_key: "biz_a".into(),
                phone_e164: "+905555000001".into(),
                name: Some("Baran".into()),
                surname: Some("Kaya".into()),
                reserved_at: Utc::now(),
                check_in: Some("2026-04-10".into()),
                check_out: Some("2026-04-12".into()),
                source: Some("whatsapp".into()),
                notes: None,
            },
        )
        .unwrap();

        let by_name = search_customers(workspace, "biz_a", Some("baran"), None, 20).unwrap();
        assert_eq!(by_name.len(), 1);
        assert_eq!(by_name[0].phone_e164, "+905555000001");

        let by_phone = search_customers(workspace, "biz_a", None, Some("5000001"), 20).unwrap();
        assert_eq!(by_phone.len(), 1);
        assert_eq!(by_phone[0].reservation_count, 1);
    }
}
