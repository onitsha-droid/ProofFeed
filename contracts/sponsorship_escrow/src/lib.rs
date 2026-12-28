//! SponsorshipEscrow — milestone-based brand sponsorship escrow for ProofFeed.
//!
//! Brands lock stablecoin collateral into an escrow campaign targeting a
//! creator's verified on-chain audience milestones (`active_subscribers` and/or
//! `lifetime_revenue`) read directly from `SubscriptionRegistry`.
//!
//! - If the creator meets the milestones on or before `deadline_ledger`, they
//!   can `claim` the escrowed payout permissionlessly (with creator auth).
//! - If `deadline_ledger` passes without the campaign being claimed, the brand
//!   can `refund` their escrowed funds.

#![no_std]

use soroban_sdk::{
    contract, contractclient, contracterror, contractevent, contractimpl, contracttype, token,
    Address, Env,
};

// ---------------------------------------------------------------------------
// Cross-contract interface to SubscriptionRegistry
// ---------------------------------------------------------------------------

/// Mirrors `subscription_registry::CreatorStats` for cross-contract reads.
#[contracttype]
#[derive(Clone, Debug, PartialEq)]
pub struct CreatorStats {
    pub active_subscribers: u32,
    pub lifetime_revenue: i128,
    pub churn_events: u32,
}

#[contractclient(name = "SubscriptionRegistryClient")]
pub trait SubscriptionRegistryInterface {
    fn get_creator_stats(env: Env, creator: Address) -> CreatorStats;
}

/// Optional cross-contract interface to ReputationStake.
#[contractclient(name = "ReputationStakeClient")]
pub trait ReputationStakeInterface {
    fn is_slashed(env: Env, creator: Address) -> bool;
}

// Soroban TTL constants (~5s/ledger => 17_280 ledgers/day).
const INSTANCE_TTL_THRESHOLD: u32 = 17_280 * 7;
const INSTANCE_TTL_BUMP: u32 = 17_280 * 30;
const PERSISTENT_TTL_THRESHOLD: u32 = 17_280 * 30;
const PERSISTENT_TTL_BUMP: u32 = 17_280 * 180;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[contracterror]
#[derive(Clone, Debug, PartialEq)]
pub enum ContractError {
    InvalidAmount = 1,
    InvalidDeadline = 2,
    InvalidTarget = 3,
    CampaignNotFound = 4,
    CampaignNotActive = 5,
    DeadlinePassed = 6,
    DeadlineNotReached = 7,
    MilestoneNotMet = 8,
    CreatorSlashed = 9,
}

// ---------------------------------------------------------------------------
// Storage keys & data structures
// ---------------------------------------------------------------------------

#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    CampaignCounter,
    Campaign(u32),
}

#[contracttype]
#[derive(Clone, Debug, PartialEq)]
pub enum CampaignStatus {
    Active,
    Claimed,
    Refunded,
}

#[contracttype]
#[derive(Clone, Debug, PartialEq)]
pub struct Campaign {
    pub id: u32,
    pub brand: Address,
    pub creator: Address,
    pub token: Address,
    pub amount: i128,
    /// Required *net-new* active subscribers above `baseline_active_subscribers`.
    pub target_active_subscribers: u32,
    /// Required *net-new* revenue above `baseline_lifetime_revenue`.
    pub target_lifetime_revenue: i128,
    /// Creator stats snapshot taken when the campaign was created.
    pub baseline_active_subscribers: u32,
    pub baseline_lifetime_revenue: i128,
    pub deadline_ledger: u32,
    pub registry: Address,
    /// Optional ReputationStake contract address. If set, `claim` is blocked
    /// when `is_slashed(creator)` returns `true`.
    pub reputation_stake: Option<Address>,
    pub status: CampaignStatus,
}

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

#[contractevent]
pub struct CampaignCreated {
    pub campaign_id: u32,
    pub brand: Address,
    pub creator: Address,
    pub amount: i128,
    pub target_active_subscribers: u32,
    pub target_lifetime_revenue: i128,
    pub deadline_ledger: u32,
}

#[contractevent]
pub struct CampaignClaimed {
    pub campaign_id: u32,
    pub creator: Address,
    pub amount: i128,
    pub ledger: u32,
}

#[contractevent]
pub struct CampaignRefunded {
    pub campaign_id: u32,
    pub brand: Address,
    pub amount: i128,
    pub ledger: u32,
}

// ---------------------------------------------------------------------------
// Contract
// ---------------------------------------------------------------------------

#[contract]
pub struct SponsorshipEscrow;

#[contractimpl]
impl SponsorshipEscrow {
    /// Fund a new milestone-based sponsorship campaign in escrow.
    ///
    /// Snapshots the creator's current `SubscriptionRegistry` stats as the
    /// baseline so milestones measure **incremental growth** during the
    /// campaign window rather than pre-existing lifetime totals.
    #[allow(clippy::too_many_arguments)]
    pub fn create_campaign(
        env: Env,
        brand: Address,
        creator: Address,
        token: Address,
        amount: i128,
        target_active_subscribers: u32,
        target_lifetime_revenue: i128,
        deadline_ledger: u32,
        registry: Address,
        reputation_stake: Option<Address>,
    ) -> Result<u32, ContractError> {
        brand.require_auth();

        if amount <= 0 {
            return Err(ContractError::InvalidAmount);
        }
        if deadline_ledger <= env.ledger().sequence() {
            return Err(ContractError::InvalidDeadline);
        }
        if target_active_subscribers == 0 && target_lifetime_revenue <= 0 {
            return Err(ContractError::InvalidTarget);
        }

        // Snapshot baseline stats from SubscriptionRegistry so targets
        // represent real new growth earned during this campaign.
        let registry_client = SubscriptionRegistryClient::new(&env, &registry);
        let baseline = registry_client.get_creator_stats(&creator);

        // Lock funds from brand into the escrow contract.
        let token_client = token::Client::new(&env, &token);
        token_client.transfer(&brand, &env.current_contract_address(), &amount);

        let campaign_id: u32 = env
            .storage()
            .instance()
            .get(&DataKey::CampaignCounter)
            .unwrap_or(0u32);
        env.storage()
            .instance()
            .set(&DataKey::CampaignCounter, &campaign_id.saturating_add(1));
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_BUMP);

        let campaign = Campaign {
            id: campaign_id,
            brand: brand.clone(),
            creator: creator.clone(),
            token,
            amount,
            target_active_subscribers,
            target_lifetime_revenue,
            baseline_active_subscribers: baseline.active_subscribers,
            baseline_lifetime_revenue: baseline.lifetime_revenue,
            deadline_ledger,
            registry,
            reputation_stake,
            status: CampaignStatus::Active,
        };

        let key = DataKey::Campaign(campaign_id);
        env.storage().persistent().set(&key, &campaign);
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_TTL_THRESHOLD, PERSISTENT_TTL_BUMP);

        env.events().publish_event(&CampaignCreated {
            campaign_id,
            brand,
            creator,
            amount,
            target_active_subscribers,
            target_lifetime_revenue,
            deadline_ledger,
        });

        Ok(campaign_id)
    }

    /// Claim the escrowed sponsorship payout once the creator's **incremental**
    /// on-chain `SubscriptionRegistry` growth since campaign creation satisfies
    /// the milestones (and the creator is not slashed in `ReputationStake`).
    pub fn claim(env: Env, campaign_id: u32) -> Result<(), ContractError> {
        let key = DataKey::Campaign(campaign_id);
        let mut campaign: Campaign = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(ContractError::CampaignNotFound)?;

        campaign.creator.require_auth();

        if campaign.status != CampaignStatus::Active {
            return Err(ContractError::CampaignNotActive);
        }

        let current_ledger = env.ledger().sequence();
        if current_ledger > campaign.deadline_ledger {
            return Err(ContractError::DeadlinePassed);
        }

        // Block claim if ReputationStake reports the creator has been slashed.
        if let Some(ref rep_addr) = campaign.reputation_stake {
            let rep_client = ReputationStakeClient::new(&env, rep_addr);
            if rep_client.is_slashed(&campaign.creator) {
                return Err(ContractError::CreatorSlashed);
            }
        }

        let registry_client = SubscriptionRegistryClient::new(&env, &campaign.registry);
        let stats = registry_client.get_creator_stats(&campaign.creator);

        let delta_subs = stats
            .active_subscribers
            .saturating_sub(campaign.baseline_active_subscribers);
        let delta_rev = stats
            .lifetime_revenue
            .saturating_sub(campaign.baseline_lifetime_revenue);

        if delta_subs < campaign.target_active_subscribers
            || delta_rev < campaign.target_lifetime_revenue
        {
            return Err(ContractError::MilestoneNotMet);
        }

        campaign.status = CampaignStatus::Claimed;
        env.storage().persistent().set(&key, &campaign);
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_TTL_THRESHOLD, PERSISTENT_TTL_BUMP);

        let token_client = token::Client::new(&env, &campaign.token);
        token_client.transfer(
            &env.current_contract_address(),
            &campaign.creator,
            &campaign.amount,
        );

        env.events().publish_event(&CampaignClaimed {
            campaign_id,
            creator: campaign.creator,
            amount: campaign.amount,
            ledger: current_ledger,
        });

        Ok(())
    }

    /// Refund the escrowed payout to the brand after `deadline_ledger` has
    /// passed without the creator claiming.
    pub fn refund(env: Env, campaign_id: u32) -> Result<(), ContractError> {
        let key = DataKey::Campaign(campaign_id);
        let mut campaign: Campaign = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(ContractError::CampaignNotFound)?;

        campaign.brand.require_auth();

        if campaign.status != CampaignStatus::Active {
            return Err(ContractError::CampaignNotActive);
        }

        let current_ledger = env.ledger().sequence();
        if current_ledger <= campaign.deadline_ledger {
            return Err(ContractError::DeadlineNotReached);
        }

        campaign.status = CampaignStatus::Refunded;
        env.storage().persistent().set(&key, &campaign);
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_TTL_THRESHOLD, PERSISTENT_TTL_BUMP);

        let token_client = token::Client::new(&env, &campaign.token);
        token_client.transfer(
            &env.current_contract_address(),
            &campaign.brand,
            &campaign.amount,
        );

        env.events().publish_event(&CampaignRefunded {
            campaign_id,
            brand: campaign.brand,
            amount: campaign.amount,
            ledger: current_ledger,
        });

        Ok(())
    }

    /// Look up a campaign by ID.
    pub fn get_campaign(env: Env, campaign_id: u32) -> Option<Campaign> {
        env.storage()
            .persistent()
            .get(&DataKey::Campaign(campaign_id))
    }
}

mod tests;
