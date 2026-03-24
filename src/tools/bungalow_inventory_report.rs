use super::traits::{Tool, ToolResult};
use async_trait::async_trait;
use chrono::NaiveDate;
use serde::Serialize;
use serde_json::json;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const DEFAULT_INVENTORY_PATH: &str = "business/bungalow_inventory.csv";

#[derive(Debug, Clone)]
struct InventoryRecord {
    unit_id: Option<String>,
    unit_name: String,
    status: Option<String>,
    available_from: Option<NaiveDate>,
    available_to: Option<NaiveDate>,
    nightly_price: Option<f64>,
    currency: Option<String>,
    max_guests: Option<u32>,
    min_nights: Option<u32>,
    pet_friendly: Option<bool>,
}

#[derive(Debug, Serialize)]
struct OptionRow {
    unit_id: Option<String>,
    unit_name: String,
    nightly_price: Option<f64>,
    currency: Option<String>,
    max_guests: Option<u32>,
    min_nights: Option<u32>,
    pet_friendly: Option<bool>,
    available_from: Option<String>,
    available_to: Option<String>,
    status: Option<String>,
}

pub struct BungalowInventoryReportTool {
    workspace_dir: PathBuf,
}

impl BungalowInventoryReportTool {
    pub fn new(workspace_dir: PathBuf) -> Self {
        Self { workspace_dir }
    }
}

fn parse_bool(value: &str) -> Option<bool> {
    let normalized = value.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "true" | "yes" | "y" | "1" | "evet" => Some(true),
        "false" | "no" | "n" | "0" | "hayir" => Some(false),
        _ => None,
    }
}

fn parse_date(value: &str) -> Option<NaiveDate> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }

    ["%Y-%m-%d", "%d.%m.%Y", "%Y/%m/%d"]
        .iter()
        .find_map(|fmt| NaiveDate::parse_from_str(trimmed, fmt).ok())
}

fn parse_u32(value: &str) -> Option<u32> {
    value.trim().parse::<u32>().ok()
}

fn parse_price(value: &str) -> Option<f64> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }

    let sanitized: String = trimmed
        .chars()
        .filter(|ch| ch.is_ascii_digit() || matches!(ch, '.' | ',' | '-'))
        .collect();

    sanitized.replace(',', ".").parse::<f64>().ok()
}

fn split_csv_line(line: &str) -> Vec<String> {
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                if in_quotes && matches!(chars.peek(), Some('"')) {
                    current.push('"');
                    let _ = chars.next();
                } else {
                    in_quotes = !in_quotes;
                }
            }
            ',' if !in_quotes => {
                cells.push(current.trim().to_string());
                current.clear();
            }
            _ => current.push(ch),
        }
    }

    cells.push(current.trim().to_string());
    cells
}

fn header_index(headers: &[String]) -> HashMap<String, usize> {
    headers
        .iter()
        .enumerate()
        .map(|(idx, header)| (header.trim().to_ascii_lowercase(), idx))
        .collect()
}

fn read_field<'a>(
    row: &'a [String],
    headers: &HashMap<String, usize>,
    aliases: &[&str],
) -> Option<&'a str> {
    aliases
        .iter()
        .find_map(|alias| headers.get(*alias).and_then(|idx| row.get(*idx)))
        .map(std::string::String::as_str)
}

fn parse_inventory(path: &Path) -> anyhow::Result<Vec<InventoryRecord>> {
    let raw = std::fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("Failed to read inventory CSV at {}: {e}", path.display()))?;

    let mut lines = raw.lines().filter(|line| !line.trim().is_empty());
    let header_line = lines
        .next()
        .ok_or_else(|| anyhow::anyhow!("Inventory CSV is empty: {}", path.display()))?;
    let headers = header_index(&split_csv_line(header_line));

    let mut records = Vec::new();
    for line in lines {
        let row = split_csv_line(line);

        let unit_name = read_field(&row, &headers, &["unit_name", "name", "bungalow_name"])
            .unwrap_or("")
            .trim()
            .to_string();

        if unit_name.is_empty() {
            continue;
        }

        records.push(InventoryRecord {
            unit_id: read_field(&row, &headers, &["unit_id", "id"]).map(str::to_owned),
            unit_name,
            status: read_field(&row, &headers, &["status"]).map(str::to_owned),
            available_from: read_field(&row, &headers, &["available_from", "checkin_from", "from"])
                .and_then(parse_date),
            available_to: read_field(&row, &headers, &["available_to", "checkout_to", "to"])
                .and_then(parse_date),
            nightly_price: read_field(&row, &headers, &["nightly_price", "price", "price_try"])
                .and_then(parse_price),
            currency: read_field(&row, &headers, &["currency"]).map(str::to_owned),
            max_guests: read_field(&row, &headers, &["max_guests", "capacity", "guests"])
                .and_then(parse_u32),
            min_nights: read_field(&row, &headers, &["min_nights"]).and_then(parse_u32),
            pet_friendly: read_field(&row, &headers, &["pet_friendly", "pets_allowed"])
                .and_then(parse_bool),
        });
    }

    Ok(records)
}

fn matches_date_window(
    record: &InventoryRecord,
    check_in: Option<NaiveDate>,
    check_out: Option<NaiveDate>,
) -> bool {
    match (check_in, check_out) {
        (Some(start), Some(end)) => {
            let from_ok = record.available_from.map_or(true, |from| from <= start);
            let to_ok = record.available_to.map_or(true, |to| to >= end);
            from_ok && to_ok
        }
        (Some(start), None) => record.available_to.map_or(true, |to| to >= start),
        (None, Some(end)) => record.available_from.map_or(true, |from| from <= end),
        (None, None) => true,
    }
}

fn is_available_status(status: Option<&str>) -> bool {
    match status.map(str::trim).filter(|value| !value.is_empty()) {
        Some(value) => {
            let normalized = value.to_ascii_lowercase();
            matches!(normalized.as_str(), "available" | "open" | "ready")
        }
        None => true,
    }
}

#[async_trait]
impl Tool for BungalowInventoryReportTool {
    fn name(&self) -> &str {
        "bungalow_inventory_report"
    }

    fn description(&self) -> &str {
        "Summarize bungalow availability and pricing from an Excel-exported CSV for reservation quoting."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Relative CSV path in workspace (default: business/bungalow_inventory.csv)"
                },
                "check_in": {
                    "type": "string",
                    "description": "Optional check-in date (YYYY-MM-DD)"
                },
                "check_out": {
                    "type": "string",
                    "description": "Optional check-out date (YYYY-MM-DD)"
                },
                "guests": {
                    "type": "integer",
                    "description": "Optional minimum guest capacity"
                },
                "pet_friendly": {
                    "type": "boolean",
                    "description": "Optional filter for pet-friendly units"
                },
                "limit": {
                    "type": "integer",
                    "description": "Maximum number of matching options to return (default: 5)"
                }
            }
        })
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<ToolResult> {
        let path = args
            .get("path")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(DEFAULT_INVENTORY_PATH);
        let full_path = self.workspace_dir.join(path);

        let check_in = args
            .get("check_in")
            .and_then(serde_json::Value::as_str)
            .and_then(parse_date);
        let check_out = args
            .get("check_out")
            .and_then(serde_json::Value::as_str)
            .and_then(parse_date);

        if let (Some(start), Some(end)) = (check_in, check_out) {
            if end <= start {
                return Ok(ToolResult {
                    success: false,
                    output: String::new(),
                    error: Some("`check_out` must be later than `check_in`".into()),
                });
            }
        }

        #[allow(clippy::cast_possible_truncation)]
        let limit = args
            .get("limit")
            .and_then(serde_json::Value::as_u64)
            .map_or(5, |value| value.clamp(1, 50) as usize);
        #[allow(clippy::cast_possible_truncation)]
        let guests = args
            .get("guests")
            .and_then(serde_json::Value::as_u64)
            .map(|value| value.clamp(1, 50) as u32);
        let pet_friendly = args
            .get("pet_friendly")
            .and_then(serde_json::Value::as_bool);

        let records = match parse_inventory(&full_path) {
            Ok(records) => records,
            Err(error) => {
                return Ok(ToolResult {
                    success: false,
                    output: String::new(),
                    error: Some(error.to_string()),
                });
            }
        };

        let mut matching: Vec<InventoryRecord> = records
            .iter()
            .filter(|record| is_available_status(record.status.as_deref()))
            .filter(|record| matches_date_window(record, check_in, check_out))
            .filter(|record| {
                guests.map_or(true, |min| {
                    record.max_guests.map_or(true, |capacity| capacity >= min)
                })
            })
            .filter(|record| {
                pet_friendly.map_or(true, |requested| {
                    if requested {
                        record.pet_friendly.unwrap_or(false)
                    } else {
                        true
                    }
                })
            })
            .cloned()
            .collect();

        matching.sort_by(
            |left, right| match (left.nightly_price, right.nightly_price) {
                (Some(a), Some(b)) => a.partial_cmp(&b).unwrap_or(Ordering::Equal),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => left.unit_name.cmp(&right.unit_name),
            },
        );

        let min_price = matching
            .iter()
            .filter_map(|row| row.nightly_price)
            .reduce(f64::min);
        let max_price = matching
            .iter()
            .filter_map(|row| row.nightly_price)
            .reduce(f64::max);
        let options: Vec<OptionRow> = matching
            .iter()
            .take(limit)
            .map(|row| OptionRow {
                unit_id: row.unit_id.clone(),
                unit_name: row.unit_name.clone(),
                nightly_price: row.nightly_price,
                currency: row.currency.clone(),
                max_guests: row.max_guests,
                min_nights: row.min_nights,
                pet_friendly: row.pet_friendly,
                available_from: row.available_from.map(|date| date.to_string()),
                available_to: row.available_to.map(|date| date.to_string()),
                status: row.status.clone(),
            })
            .collect();

        let output = serde_json::to_string_pretty(&json!({
            "inventory_path": path,
            "requested_filters": {
                "check_in": check_in.map(|date| date.to_string()),
                "check_out": check_out.map(|date| date.to_string()),
                "guests": guests,
                "pet_friendly": pet_friendly,
            },
            "summary": {
                "total_records": records.len(),
                "matching_records": matching.len(),
                "shown_records": options.len(),
                "min_nightly_price": min_price,
                "max_nightly_price": max_price,
            },
            "options": options,
            "notes": [
                "Use this output to quote only inventory that exists in CSV source data.",
                "If no options match, propose nearby dates and trigger human handoff for special pricing exceptions."
            ]
        }))?;

        Ok(ToolResult {
            success: true,
            output,
            error: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn split_csv_line_supports_quoted_cells() {
        let cells = split_csv_line("A1,\"Bungalow, Deluxe\",available");
        assert_eq!(cells[0], "A1");
        assert_eq!(cells[1], "Bungalow, Deluxe");
        assert_eq!(cells[2], "available");
    }

    #[tokio::test]
    async fn execute_filters_and_sorts_inventory() {
        let tmp = TempDir::new().unwrap();
        let business_dir = tmp.path().join("business");
        std::fs::create_dir_all(&business_dir).unwrap();
        let csv_path = business_dir.join("bungalow_inventory.csv");

        std::fs::write(
            &csv_path,
            concat!(
                "unit_id,unit_name,status,available_from,available_to,nightly_price,currency,max_guests,min_nights,pet_friendly\n",
                "A1,Lake View,available,2026-03-01,2026-03-31,4200,TRY,2,1,true\n",
                "A2,Family House,available,2026-03-01,2026-03-31,5200,TRY,5,2,false\n",
                "A3,Forest Suite,blocked,2026-03-01,2026-03-31,3800,TRY,2,1,true\n"
            ),
        )
        .unwrap();

        let tool = BungalowInventoryReportTool::new(tmp.path().to_path_buf());
        let result = tool
            .execute(json!({
                "check_in": "2026-03-10",
                "check_out": "2026-03-12",
                "guests": 2,
                "pet_friendly": true,
                "limit": 5
            }))
            .await
            .unwrap();

        assert!(result.success);
        let parsed: serde_json::Value = serde_json::from_str(&result.output).unwrap();
        assert_eq!(parsed["summary"]["matching_records"], 1);
        assert_eq!(parsed["options"][0]["unit_id"], "A1");
    }
}
