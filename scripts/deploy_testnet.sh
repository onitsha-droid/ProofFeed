#!/usr/bin/env bash
# scripts/deploy_testnet.sh
#
# Build, deploy, and initialize all three ProofFeed Soroban contracts on
# Stellar testnet:
#   1. SubscriptionRegistry
#   2. ReputationStake
#   3. SponsorshipEscrow
#
# Usage:
#   ./scripts/deploy_testnet.sh <stellar-identity-name> [usdc-sac-contract-id]
#
# If [usdc-sac-contract-id] is omitted, the script resolves the testnet native
# XLM SAC address via `stellar contract id asset --asset native` so you can
# test immediately without a custom USDC issuer.

set -euo pipefail

if [[ $# -lt 1 ]]; then
  echo "Usage: $0 <stellar-identity-name> [token-contract-id]" >&2
  exit 1
fi

IDENTITY="$1"
NETWORK="testnet"
RENEWAL_COOLDOWN_SECS="${RENEWAL_COOLDOWN_SECS:-2505600}" # ~29 days
STAKE_COOLDOWN_LEDGERS="${STAKE_COOLDOWN_LEDGERS:-120960}" # ~7 days
DISPUTE_BOND="${DISPUTE_BOND:-10000000}" # 1 USDC / 1 XLM in stroops (7 decimals)
DISPUTE_TIMEOUT_LEDGERS="${DISPUTE_TIMEOUT_LEDGERS:-241920}" # ~14 days

CLI_BIN="${STELLAR_CLI:-stellar}"
if ! command -v "${CLI_BIN}" >/dev/null 2>&1; then
  CLI_BIN="soroban"
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
cd "${REPO_ROOT}"

ADMIN_ADDR="$("${CLI_BIN}" keys address "${IDENTITY}")"
TOKEN_ID="${2:-$("${CLI_BIN}" contract id asset --asset native --network "${NETWORK}")}"

echo "==> ProofFeed — Testnet Deployment & Initialization"
echo "    CLI       : ${CLI_BIN}"
echo "    Identity  : ${IDENTITY} (${ADMIN_ADDR})"
echo "    Token SAC : ${TOKEN_ID}"
echo "    Network   : ${NETWORK}"
echo ""

deploy_contract() {
  local dir="$1"
  local wasm="$2"
  echo "==> Building ${dir}..." >&2
  (cd "${dir}" && "${CLI_BIN}" contract build)
  echo "==> Deploying ${dir}..." >&2
  "${CLI_BIN}" contract deploy \
    --wasm "${wasm}" \
    --source "${IDENTITY}" \
    --network "${NETWORK}"
}

REGISTRY_ID="$(deploy_contract "contracts/subscription_registry" "target/wasm32-unknown-unknown/release/subscription_registry.wasm")"
REPUTATION_ID="$(deploy_contract "contracts/reputation_stake" "target/wasm32-unknown-unknown/release/reputation_stake.wasm")"
ESCROW_ID="$(deploy_contract "contracts/sponsorship_escrow" "target/wasm32-unknown-unknown/release/sponsorship_escrow.wasm")"

echo ""
echo "==> Initializing SubscriptionRegistry..."
"${CLI_BIN}" contract invoke \
  --id "${REGISTRY_ID}" \
  --source "${IDENTITY}" \
  --network "${NETWORK}" \
  -- initialize \
  --token "${TOKEN_ID}" \
  --renewal_cooldown_secs "${RENEWAL_COOLDOWN_SECS}"

echo "==> Initializing ReputationStake..."
"${CLI_BIN}" contract invoke \
  --id "${REPUTATION_ID}" \
  --source "${IDENTITY}" \
  --network "${NETWORK}" \
  -- initialize \
  --arbitrator "${ADMIN_ADDR}" \
  --cooldown_ledgers "${STAKE_COOLDOWN_LEDGERS}" \
  --token "${TOKEN_ID}" \
  --slash_recipient "${ADMIN_ADDR}" \
  --dispute_bond "${DISPUTE_BOND}" \
  --dispute_timeout_ledgers "${DISPUTE_TIMEOUT_LEDGERS}"

echo ""
echo "==> Deployment & initialization complete!"
echo "    CONTRACT_ID=${REGISTRY_ID}"
echo "    REPUTATION_CONTRACT_ID=${REPUTATION_ID}"
echo "    ESCROW_CONTRACT_ID=${ESCROW_ID}"
echo "    TOKEN_CONTRACT_ID=${TOKEN_ID}"
