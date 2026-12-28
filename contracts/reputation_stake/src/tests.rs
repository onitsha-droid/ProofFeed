//! Tests for ReputationStake.
//!
//! Coverage:
//!   - Staking: basic deposit, zero-amount error, double-stake error.
//!   - Withdrawal: clean after cooldown, blocked before cooldown,
//!     blocked with open disputes.
//!   - Dispute flow: raise dispute, successful slash, rejected dispute.
//!   - Errors: not-initialised, not-arbitrator, dispute-not-found,
//!     dispute-already-resolved.

#![cfg(test)]

extern crate std;

use soroban_sdk::{
    testutils::{Address as _, Ledger as _},
    token, Address, Env, String,
};

use crate::{
    ContractError, DisputeOutcome, DisputeStatus, ReputationStake,
    ReputationStakeClient,
};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

const COOLDOWN: u32 = 100; // short cooldown for tests
const STAKE_AMOUNT: i128 = 1_000_000;
const DISPUTE_BOND: i128 = 100_000;
const DISPUTE_TIMEOUT: u32 = 50;

/// Set up a fresh Env with a mock SAC token and ReputationStake deployed and
/// initialised.
///
/// Returns `(env, contract_id, arbitrator, token_id, slash_recipient)`.
fn setup_with_bond(bond: i128) -> (Env, Address, Address, Address, Address) {
    let env = Env::default();
    env.mock_all_auths();
    let token_admin = Address::generate(&env);
    let token_id = env
        .register_stellar_asset_contract_v2(token_admin)
        .address();
    let contract_id = env.register(ReputationStake, ());
    let arbitrator = Address::generate(&env);
    let slash_recipient = Address::generate(&env);
    let client = ReputationStakeClient::new(&env, &contract_id);
    client.initialize(
        &arbitrator,
        &COOLDOWN,
        &token_id,
        &slash_recipient,
        &bond,
        &DISPUTE_TIMEOUT,
    );
    (env, contract_id, arbitrator, token_id, slash_recipient)
}

fn setup() -> (Env, Address, Address, Address, Address) {
    setup_with_bond(0)
}

/// Advance the ledger sequence by `n` ledgers.
fn advance_ledger(env: &Env, n: u32) {
    env.ledger().with_mut(|li| {
        li.sequence_number = li.sequence_number.saturating_add(n);
    });
}

/// Mint collateral and register a creator's stake (panics on error).
fn stake(env: &Env, token_id: &Address, client: &ReputationStakeClient, creator: &Address) {
    token::StellarAssetClient::new(env, token_id).mint(creator, &STAKE_AMOUNT);
    client.stake(creator, &STAKE_AMOUNT);
}

// ---------------------------------------------------------------------------
// initialize
// ---------------------------------------------------------------------------

#[test]
fn test_initialize_sets_config() {
    let env = Env::default();
    env.mock_all_auths();
    let token_id = env
        .register_stellar_asset_contract_v2(Address::generate(&env))
        .address();
    let contract_id = env.register(ReputationStake, ());
    let client = ReputationStakeClient::new(&env, &contract_id);
    let arbitrator = Address::generate(&env);
    let slash_recipient = Address::generate(&env);

    client.initialize(
        &arbitrator,
        &COOLDOWN,
        &token_id,
        &slash_recipient,
        &0,
        &DISPUTE_TIMEOUT,
    );
    // Verify initialisation by performing a subsequent staking call.
    let creator = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&creator, &STAKE_AMOUNT);
    client.stake(&creator, &STAKE_AMOUNT);
}

#[test]
fn test_initialize_returns_error_on_second_call() {
    let (env, contract_id, arbitrator, token_id, slash_recipient) = setup();
    let client = ReputationStakeClient::new(&env, &contract_id);

    let result = client.try_initialize(
        &arbitrator,
        &COOLDOWN,
        &token_id,
        &slash_recipient,
        &0,
        &DISPUTE_TIMEOUT,
    );
    assert_eq!(result, Err(Ok(ContractError::AlreadyInitialized)));
}

// ---------------------------------------------------------------------------
// stake
// ---------------------------------------------------------------------------

#[test]
fn test_stake_stores_record() {
    let (env, contract_id, _, token_id, _) = setup();
    let client = ReputationStakeClient::new(&env, &contract_id);
    let creator = Address::generate(&env);

    stake(&env, &token_id, &client, &creator);

    let record = client.get_stake(&creator).unwrap();
    assert_eq!(record.amount, STAKE_AMOUNT);
    assert_eq!(record.open_disputes, 0);
}

#[test]
fn test_stake_returns_error_for_zero_amount() {
    let (env, contract_id, _, _, _) = setup();
    let client = ReputationStakeClient::new(&env, &contract_id);
    let creator = Address::generate(&env);

    let result = client.try_stake(&creator, &0);
    assert_eq!(result, Err(Ok(ContractError::ZeroStake)));
}

#[test]
fn test_stake_returns_error_when_already_staked() {
    let (env, contract_id, _, token_id, _) = setup();
    let client = ReputationStakeClient::new(&env, &contract_id);
    let creator = Address::generate(&env);

    stake(&env, &token_id, &client, &creator);

    let result = client.try_stake(&creator, &STAKE_AMOUNT);
    assert_eq!(result, Err(Ok(ContractError::AlreadyStaked)));
}

#[test]
fn test_stake_returns_error_when_not_initialized() {
    let env = Env::default();
    env.mock_all_auths();
    let contract_id = env.register(ReputationStake, ());
    let client = ReputationStakeClient::new(&env, &contract_id);
    let creator = Address::generate(&env);

    let result = client.try_stake(&creator, &STAKE_AMOUNT);
    assert_eq!(result, Err(Ok(ContractError::NotInitialized)));
}

// ---------------------------------------------------------------------------
// withdraw — clean path (after cooldown, no disputes)
// ---------------------------------------------------------------------------

#[test]
fn test_withdraw_succeeds_after_cooldown() {
    let (env, contract_id, _, token_id, _) = setup();
    let client = ReputationStakeClient::new(&env, &contract_id);
    let creator = Address::generate(&env);

    stake(&env, &token_id, &client, &creator);
    advance_ledger(&env, COOLDOWN);

    client.withdraw(&creator);

    // Stake record should be removed.
    assert!(client.get_stake(&creator).is_none());
}

// ---------------------------------------------------------------------------
// withdraw — blocked before cooldown
// ---------------------------------------------------------------------------

#[test]
fn test_withdraw_fails_before_cooldown() {
    let (env, contract_id, _, token_id, _) = setup();
    let client = ReputationStakeClient::new(&env, &contract_id);
    let creator = Address::generate(&env);

    stake(&env, &token_id, &client, &creator);
    // Advance by less than the required cooldown.
    advance_ledger(&env, COOLDOWN - 1);

    let result = client.try_withdraw(&creator);
    assert_eq!(result, Err(Ok(ContractError::CooldownNotElapsed)));
}

#[test]
fn test_withdraw_fails_when_no_stake() {
    let (env, contract_id, _, _, _) = setup();
    let client = ReputationStakeClient::new(&env, &contract_id);
    let creator = Address::generate(&env);

    let result = client.try_withdraw(&creator);
    assert_eq!(result, Err(Ok(ContractError::NoStake)));
}

// ---------------------------------------------------------------------------
// withdraw — blocked by open dispute
// ---------------------------------------------------------------------------

#[test]
fn test_withdraw_blocked_by_open_dispute() {
    let (env, contract_id, _, token_id, _) = setup();
    let client = ReputationStakeClient::new(&env, &contract_id);
    let creator = Address::generate(&env);
    let disputer = Address::generate(&env);

    stake(&env, &token_id, &client, &creator);
    advance_ledger(&env, COOLDOWN);

    // Open a dispute.
    let evidence = String::from_str(&env, "ipfs://Qm123abc");
    client.raise_dispute(&creator, &disputer, &evidence);

    // Withdrawal should be blocked even though cooldown elapsed.
    let result = client.try_withdraw(&creator);
    assert_eq!(result, Err(Ok(ContractError::DisputeActive)));
}

#[test]
fn test_withdraw_unblocked_after_dispute_rejected() {
    // A rejected dispute (outcome = Rejected) decrements open_disputes,
    // allowing withdrawal after cooldown.
    let (env, contract_id, _, token_id, _) = setup();
    let client = ReputationStakeClient::new(&env, &contract_id);
    let creator = Address::generate(&env);
    let disputer = Address::generate(&env);

    stake(&env, &token_id, &client, &creator);
    advance_ledger(&env, COOLDOWN);

    let evidence = String::from_str(&env, "ipfs://Qm123abc");
    let dispute_id = client.raise_dispute(&creator, &disputer, &evidence);

    // Arbitrator rejects the dispute.
    client.resolve_dispute(&dispute_id, &false);

    // Now withdrawal should succeed.
    client.withdraw(&creator);
    assert!(client.get_stake(&creator).is_none());
}

// ---------------------------------------------------------------------------
// raise_dispute
// ---------------------------------------------------------------------------

#[test]
fn test_raise_dispute_creates_record() {
    let (env, contract_id, _, token_id, _) = setup();
    let client = ReputationStakeClient::new(&env, &contract_id);
    let creator = Address::generate(&env);
    let disputer = Address::generate(&env);

    stake(&env, &token_id, &client, &creator);

    let evidence = String::from_str(&env, "ipfs://Qmabc");
    let dispute_id = client.raise_dispute(&creator, &disputer, &evidence);

    let dispute = client.get_dispute(&dispute_id).unwrap();
    assert_eq!(dispute.creator, creator);
    assert_eq!(dispute.disputer, disputer);
    assert_eq!(dispute.status, DisputeStatus::Open);
}

#[test]
fn test_raise_dispute_increments_open_disputes_on_stake() {
    let (env, contract_id, _, token_id, _) = setup();
    let client = ReputationStakeClient::new(&env, &contract_id);
    let creator = Address::generate(&env);
    let disputer = Address::generate(&env);

    stake(&env, &token_id, &client, &creator);

    let evidence = String::from_str(&env, "evidence_hash");
    client.raise_dispute(&creator, &disputer, &evidence);

    let record = client.get_stake(&creator).unwrap();
    assert_eq!(record.open_disputes, 1);
}

#[test]
fn test_raise_dispute_returns_error_when_no_stake() {
    let (env, contract_id, _, _, _) = setup();
    let client = ReputationStakeClient::new(&env, &contract_id);
    let creator = Address::generate(&env);
    let disputer = Address::generate(&env);

    // No stake registered.
    let evidence = String::from_str(&env, "evidence_hash");
    let result = client.try_raise_dispute(&creator, &disputer, &evidence);
    assert_eq!(result, Err(Ok(ContractError::NoStake)));
}

#[test]
fn test_raise_dispute_ids_are_monotonically_increasing() {
    let (env, contract_id, _, token_id, _) = setup();
    let client = ReputationStakeClient::new(&env, &contract_id);
    let creator = Address::generate(&env);
    let disputer = Address::generate(&env);

    stake(&env, &token_id, &client, &creator);

    let ev = String::from_str(&env, "e1");
    let id0 = client.raise_dispute(&creator, &disputer, &ev);
    let id1 = client.raise_dispute(&creator, &disputer, &ev);
    assert!(id1 > id0);
}

// ---------------------------------------------------------------------------
// resolve_dispute — slash path
// ---------------------------------------------------------------------------

#[test]
fn test_resolve_dispute_slash_zeroes_stake() {
    let (env, contract_id, _, token_id, slash_recipient) = setup();
    let client = ReputationStakeClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);
    let creator = Address::generate(&env);
    let disputer = Address::generate(&env);

    stake(&env, &token_id, &client, &creator);
    assert_eq!(token_client.balance(&contract_id), STAKE_AMOUNT);

    let evidence = String::from_str(&env, "fraud_proof_hash");
    let dispute_id = client.raise_dispute(&creator, &disputer, &evidence);

    // Arbitrator upholds the dispute.
    client.resolve_dispute(&dispute_id, &true);

    // Stake amount should be zeroed out and transferred to slash_recipient.
    let record = client.get_stake(&creator).unwrap();
    assert_eq!(record.amount, 0);
    assert_eq!(record.open_disputes, 0);
    assert_eq!(token_client.balance(&contract_id), 0);
    assert_eq!(token_client.balance(&slash_recipient), STAKE_AMOUNT);
}

#[test]
fn test_resolve_dispute_slash_updates_dispute_status() {
    let (env, contract_id, _, token_id, _) = setup();
    let client = ReputationStakeClient::new(&env, &contract_id);
    let creator = Address::generate(&env);
    let disputer = Address::generate(&env);

    stake(&env, &token_id, &client, &creator);

    let evidence = String::from_str(&env, "evidence");
    let dispute_id = client.raise_dispute(&creator, &disputer, &evidence);
    client.resolve_dispute(&dispute_id, &true);

    let dispute = client.get_dispute(&dispute_id).unwrap();
    assert_eq!(
        dispute.status,
        DisputeStatus::Resolved(DisputeOutcome::Upheld)
    );
}

// ---------------------------------------------------------------------------
// resolve_dispute — no-slash path
// ---------------------------------------------------------------------------

#[test]
fn test_resolve_dispute_no_slash_preserves_stake() {
    let (env, contract_id, _, token_id, _) = setup();
    let client = ReputationStakeClient::new(&env, &contract_id);
    let creator = Address::generate(&env);
    let disputer = Address::generate(&env);

    stake(&env, &token_id, &client, &creator);

    let evidence = String::from_str(&env, "evidence");
    let dispute_id = client.raise_dispute(&creator, &disputer, &evidence);

    // Arbitrator rejects the dispute.
    client.resolve_dispute(&dispute_id, &false);

    let record = client.get_stake(&creator).unwrap();
    assert_eq!(record.amount, STAKE_AMOUNT); // unchanged
    assert_eq!(record.open_disputes, 0); // dispute closed
}

#[test]
fn test_resolve_dispute_rejected_updates_dispute_status() {
    let (env, contract_id, _, token_id, _) = setup();
    let client = ReputationStakeClient::new(&env, &contract_id);
    let creator = Address::generate(&env);
    let disputer = Address::generate(&env);

    stake(&env, &token_id, &client, &creator);

    let evidence = String::from_str(&env, "evidence");
    let dispute_id = client.raise_dispute(&creator, &disputer, &evidence);
    client.resolve_dispute(&dispute_id, &false);

    let dispute = client.get_dispute(&dispute_id).unwrap();
    assert_eq!(
        dispute.status,
        DisputeStatus::Resolved(DisputeOutcome::Rejected)
    );
}

// ---------------------------------------------------------------------------
// resolve_dispute — error paths
// ---------------------------------------------------------------------------

#[test]
fn test_resolve_dispute_returns_error_for_unknown_id() {
    let (env, contract_id, _, _, _) = setup();
    let client = ReputationStakeClient::new(&env, &contract_id);

    let result = client.try_resolve_dispute(&99, &true);
    assert_eq!(result, Err(Ok(ContractError::DisputeNotFound)));
}

#[test]
fn test_resolve_dispute_returns_error_on_double_resolution() {
    let (env, contract_id, _, token_id, _) = setup();
    let client = ReputationStakeClient::new(&env, &contract_id);
    let creator = Address::generate(&env);
    let disputer = Address::generate(&env);

    stake(&env, &token_id, &client, &creator);

    let evidence = String::from_str(&env, "evidence");
    let dispute_id = client.raise_dispute(&creator, &disputer, &evidence);
    client.resolve_dispute(&dispute_id, &false);

    // Resolving again should fail.
    let result = client.try_resolve_dispute(&dispute_id, &true);
    assert_eq!(result, Err(Ok(ContractError::DisputeAlreadyResolved)));
}

#[test]
fn test_stake_and_withdraw_transfer_real_tokens() {
    let (env, contract_id, _, token_id, _) = setup();
    let client = ReputationStakeClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);
    let creator = Address::generate(&env);

    stake(&env, &token_id, &client, &creator);
    assert_eq!(token_client.balance(&creator), 0);
    assert_eq!(token_client.balance(&contract_id), STAKE_AMOUNT);

    advance_ledger(&env, COOLDOWN);
    client.withdraw(&creator);

    assert_eq!(token_client.balance(&creator), STAKE_AMOUNT);
    assert_eq!(token_client.balance(&contract_id), 0);
}

#[test]
fn test_dispute_bond_refunded_on_upheld_and_slashed_on_rejected() {
    let (env, contract_id, _, token_id, slash_recipient) = setup_with_bond(DISPUTE_BOND);
    let client = ReputationStakeClient::new(&env, &contract_id);
    let tc = token::Client::new(&env, &token_id);
    let sac = token::StellarAssetClient::new(&env, &token_id);

    let creator = Address::generate(&env);
    let disputer1 = Address::generate(&env);
    let disputer2 = Address::generate(&env);

    stake(&env, &token_id, &client, &creator);
    sac.mint(&disputer1, &DISPUTE_BOND);
    sac.mint(&disputer2, &DISPUTE_BOND);

    let ev = String::from_str(&env, "ipfs://proof");
    let d1 = client.raise_dispute(&creator, &disputer1, &ev);
    assert_eq!(tc.balance(&disputer1), 0);

    // Rejected dispute slashes the disputer's bond to slash_recipient.
    client.resolve_dispute(&d1, &false);
    assert_eq!(tc.balance(&disputer1), 0);
    assert_eq!(tc.balance(&slash_recipient), DISPUTE_BOND);
    assert!(!client.is_slashed(&creator));

    // Upheld dispute refunds disputer2's bond and slashes creator stake.
    let d2 = client.raise_dispute(&creator, &disputer2, &ev);
    client.resolve_dispute(&d2, &true);
    assert_eq!(tc.balance(&disputer2), DISPUTE_BOND);
    assert_eq!(tc.balance(&slash_recipient), DISPUTE_BOND + STAKE_AMOUNT);
    assert!(client.is_slashed(&creator));
}

#[test]
fn test_expire_dispute_unblocks_creator_and_refunds_bond() {
    let (env, contract_id, _, token_id, _) = setup_with_bond(DISPUTE_BOND);
    let client = ReputationStakeClient::new(&env, &contract_id);
    let tc = token::Client::new(&env, &token_id);
    let sac = token::StellarAssetClient::new(&env, &token_id);

    let creator = Address::generate(&env);
    let disputer = Address::generate(&env);

    stake(&env, &token_id, &client, &creator);
    sac.mint(&disputer, &DISPUTE_BOND);

    let ev = String::from_str(&env, "ipfs://stale");
    let d = client.raise_dispute(&creator, &disputer, &ev);

    // Cannot expire before timeout.
    assert_eq!(
        client.try_expire_dispute(&d),
        Err(Ok(ContractError::DisputeNotExpired))
    );

    // Advance past timeout and expire permissionlessly.
    advance_ledger(&env, DISPUTE_TIMEOUT);
    client.expire_dispute(&d);
    assert_eq!(tc.balance(&disputer), DISPUTE_BOND);
    assert_eq!(client.get_stake(&creator).unwrap().open_disputes, 0);

    // Creator can now withdraw once cooldown also elapses.
    advance_ledger(&env, COOLDOWN);
    client.withdraw(&creator);
    assert!(client.get_stake(&creator).is_none());
}
