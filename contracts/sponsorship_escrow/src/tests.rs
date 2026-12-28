//! Tests for SponsorshipEscrow with cross-contract SubscriptionRegistry calls.

#![cfg(test)]

extern crate std;

use reputation_stake::{ReputationStake, ReputationStakeClient};
use soroban_sdk::{
    symbol_short,
    testutils::{Address as _, Ledger as _},
    token, vec, Address, Env, String,
};
use subscription_registry::{SubscriptionRegistry, SubscriptionRegistryClient, Tier};

use crate::{
    CampaignStatus, ContractError, SponsorshipEscrow, SponsorshipEscrowClient,
};

fn setup() -> (Env, Address, Address, Address) {
    let env = Env::default();
    env.mock_all_auths();

    let token_admin = Address::generate(&env);
    let token_id = env
        .register_stellar_asset_contract_v2(token_admin)
        .address();

    let registry_id = env.register(SubscriptionRegistry, ());
    let registry_client = SubscriptionRegistryClient::new(&env, &registry_id);
    registry_client.initialize(&token_id, &0);

    let escrow_id = env.register(SponsorshipEscrow, ());

    (env, escrow_id, registry_id, token_id)
}

fn register_creator_with_tier(env: &Env, registry_id: &Address, creator: &Address) {
    let registry = SubscriptionRegistryClient::new(env, registry_id);
    let tiers = vec![
        env,
        Tier {
            id: 1,
            price: 10_000_000, // 10 USDC
            name: symbol_short!("pro"),
        },
    ];
    registry.register_creator(creator, &tiers);
}

#[test]
fn test_create_and_claim_when_milestones_met() {
    let (env, escrow_id, registry_id, token_id) = setup();
    let escrow = SponsorshipEscrowClient::new(&env, &escrow_id);
    let registry = SubscriptionRegistryClient::new(&env, &registry_id);
    let sac = token::StellarAssetClient::new(&env, &token_id);
    let tc = token::Client::new(&env, &token_id);

    let brand = Address::generate(&env);
    let creator = Address::generate(&env);
    let sub1 = Address::generate(&env);
    let sub2 = Address::generate(&env);

    register_creator_with_tier(&env, &registry_id, &creator);
    sac.mint(&brand, &100_000_000);
    sac.mint(&sub1, &20_000_000);
    sac.mint(&sub2, &20_000_000);

    let deadline = env.ledger().sequence() + 500;
    let campaign_id = escrow.create_campaign(
        &brand,
        &creator,
        &token_id,
        &100_000_000,
        &2,          // target_active_subscribers
        &20_000_000, // target_lifetime_revenue
        &deadline,
        &registry_id,
        &None,
    );

    assert_eq!(tc.balance(&brand), 0);
    assert_eq!(tc.balance(&escrow_id), 100_000_000);

    // Only 1 subscriber so far -> MilestoneNotMet.
    registry.subscribe(&sub1, &creator, &1);
    assert_eq!(
        escrow.try_claim(&campaign_id),
        Err(Ok(ContractError::MilestoneNotMet))
    );

    // 2nd subscriber hits both active_subscribers=2 and lifetime_revenue=20_000_000.
    registry.subscribe(&sub2, &creator, &1);
    escrow.claim(&campaign_id);

    assert_eq!(tc.balance(&escrow_id), 0);
    // Creator received 20M from subs + 100M from sponsorship.
    assert_eq!(tc.balance(&creator), 120_000_000);
    assert_eq!(
        escrow.get_campaign(&campaign_id).unwrap().status,
        CampaignStatus::Claimed
    );

    // Cannot claim twice.
    assert_eq!(
        escrow.try_claim(&campaign_id),
        Err(Ok(ContractError::CampaignNotActive))
    );
}

#[test]
fn test_refund_after_deadline_when_unclaimed() {
    let (env, escrow_id, registry_id, token_id) = setup();
    let escrow = SponsorshipEscrowClient::new(&env, &escrow_id);
    let sac = token::StellarAssetClient::new(&env, &token_id);
    let tc = token::Client::new(&env, &token_id);

    let brand = Address::generate(&env);
    let creator = Address::generate(&env);
    register_creator_with_tier(&env, &registry_id, &creator);
    sac.mint(&brand, &50_000_000);

    let deadline = env.ledger().sequence() + 100;
    let campaign_id = escrow.create_campaign(
        &brand,
        &creator,
        &token_id,
        &50_000_000,
        &5,
        &0,
        &deadline,
        &registry_id,
        &None,
    );

    // Refund before deadline fails.
    assert_eq!(
        escrow.try_refund(&campaign_id),
        Err(Ok(ContractError::DeadlineNotReached))
    );

    // Advance past deadline.
    env.ledger().with_mut(|li| {
        li.sequence_number = deadline + 1;
    });

    // Claim after deadline fails.
    assert_eq!(
        escrow.try_claim(&campaign_id),
        Err(Ok(ContractError::DeadlinePassed))
    );

    // Refund succeeds.
    escrow.refund(&campaign_id);
    assert_eq!(tc.balance(&brand), 50_000_000);
    assert_eq!(tc.balance(&escrow_id), 0);
    assert_eq!(
        escrow.get_campaign(&campaign_id).unwrap().status,
        CampaignStatus::Refunded
    );
}

#[test]
fn test_create_campaign_validation() {
    let (env, escrow_id, registry_id, token_id) = setup();
    let escrow = SponsorshipEscrowClient::new(&env, &escrow_id);
    let brand = Address::generate(&env);
    let creator = Address::generate(&env);
    let deadline = env.ledger().sequence() + 50;

    assert_eq!(
        escrow.try_create_campaign(&brand, &creator, &token_id, &0, &1, &0, &deadline, &registry_id, &None),
        Err(Ok(ContractError::InvalidAmount))
    );
    assert_eq!(
        escrow.try_create_campaign(
            &brand,
            &creator,
            &token_id,
            &1000,
            &1,
            &0,
            &env.ledger().sequence(),
            &registry_id,
            &None
        ),
        Err(Ok(ContractError::InvalidDeadline))
    );
    assert_eq!(
        escrow.try_create_campaign(&brand, &creator, &token_id, &1000, &0, &0, &deadline, &registry_id, &None),
        Err(Ok(ContractError::InvalidTarget))
    );
}

#[test]
fn test_delta_milestones_require_new_growth_after_campaign_creation() {
    let (env, escrow_id, registry_id, token_id) = setup();
    let escrow = SponsorshipEscrowClient::new(&env, &escrow_id);
    let registry = SubscriptionRegistryClient::new(&env, &registry_id);
    let sac = token::StellarAssetClient::new(&env, &token_id);

    let brand = Address::generate(&env);
    let creator = Address::generate(&env);
    let existing = Address::generate(&env);
    let new_sub = Address::generate(&env);

    register_creator_with_tier(&env, &registry_id, &creator);
    sac.mint(&brand, &50_000_000);
    sac.mint(&existing, &20_000_000);
    sac.mint(&new_sub, &20_000_000);

    // Creator already has 1 subscriber / 10 USDC BEFORE campaign starts.
    registry.subscribe(&existing, &creator, &1);

    let deadline = env.ledger().sequence() + 500;
    let campaign_id = escrow.create_campaign(
        &brand,
        &creator,
        &token_id,
        &50_000_000,
        &1,          // needs +1 NEW active subscriber
        &10_000_000, // needs +10 USDC NEW revenue
        &deadline,
        &registry_id,
        &None,
    );

    // Pre-existing subscriber does NOT count toward delta target.
    assert_eq!(
        escrow.try_claim(&campaign_id),
        Err(Ok(ContractError::MilestoneNotMet))
    );

    // New subscriber satisfies delta milestone.
    registry.subscribe(&new_sub, &creator, &1);
    escrow.claim(&campaign_id);
    assert_eq!(
        escrow.get_campaign(&campaign_id).unwrap().status,
        CampaignStatus::Claimed
    );
}

#[test]
fn test_claim_blocked_when_creator_slashed_in_reputation_stake() {
    let (env, escrow_id, registry_id, token_id) = setup();
    let escrow = SponsorshipEscrowClient::new(&env, &escrow_id);
    let registry = SubscriptionRegistryClient::new(&env, &registry_id);
    let rep_id = env.register(ReputationStake, ());
    let rep = ReputationStakeClient::new(&env, &rep_id);
    let sac = token::StellarAssetClient::new(&env, &token_id);

    let arbitrator = Address::generate(&env);
    let slash_recipient = Address::generate(&env);
    let brand = Address::generate(&env);
    let creator = Address::generate(&env);
    let sub = Address::generate(&env);
    let disputer = Address::generate(&env);

    rep.initialize(&arbitrator, &10, &token_id, &slash_recipient, &0, &100);
    register_creator_with_tier(&env, &registry_id, &creator);
    sac.mint(&creator, &10_000_000);
    sac.mint(&brand, &50_000_000);
    sac.mint(&sub, &20_000_000);

    rep.stake(&creator, &10_000_000);
    let deadline = env.ledger().sequence() + 500;
    let campaign_id = escrow.create_campaign(
        &brand,
        &creator,
        &token_id,
        &50_000_000,
        &1,
        &0,
        &deadline,
        &registry_id,
        &Some(rep_id),
    );

    // Creator hits milestone, then gets slashed before claiming.
    registry.subscribe(&sub, &creator, &1);
    let dispute_id = rep.raise_dispute(&creator, &disputer, &String::from_str(&env, "ipfs://fraud"));
    rep.resolve_dispute(&dispute_id, &true);

    assert_eq!(
        escrow.try_claim(&campaign_id),
        Err(Ok(ContractError::CreatorSlashed))
    );
}
