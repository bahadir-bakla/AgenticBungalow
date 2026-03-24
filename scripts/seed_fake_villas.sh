#!/usr/bin/env bash
set -euo pipefail

WORKSPACE_DIR="${1:-${ZEROCLAW_WORKSPACE:-$HOME/.zeroclaw/workspace}}"
TARGET_DIR="${WORKSPACE_DIR}/business"
TARGET_FILE="${TARGET_DIR}/bungalow_inventory.csv"
SOURCE_FILE="dev/fixtures/fake-db/bungalow_inventory.csv"

mkdir -p "${TARGET_DIR}"
cp "${SOURCE_FILE}" "${TARGET_FILE}"

printf 'Seeded fake villas to %s\n' "${TARGET_FILE}"
printf 'Rows: %s\n' "$(($(wc -l < "${TARGET_FILE}") - 1))"
