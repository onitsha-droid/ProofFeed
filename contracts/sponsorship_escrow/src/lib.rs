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
    pub target_active_subscribers: u32,
    pub target_lifetime_revenue: i128,
    pub deadline_ledger: u32,
    pub registry: Address,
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

        let campaign = Campaign {
            id: campaign_id,
            brand: brand.clone(),
            creator: creator.clone(),
            token,
            amount,
            target_active_subscribers,
            target_lifetime_revenue,
            deadline_ledger,
            registry,
            status: CampaignStatus::Active,
        };

        env.storage()
            .persistent()
            .set(&DataKey::Campaign(campaign_id), &campaign);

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

    /// Claim the escrowed sponsorship payout once the creator's on-chain
    /// `SubscriptionRegistry` stats satisfy the campaign milestones.
    pub fn claim(env: Env, campaign_id: u32) -> Result<(), ContractError> {
        let mut campaign: Campaign = env
            .storage()
            .persistent()
            .get(&DataKey::Campaign(campaign_id))
            .ok_or(ContractError::CampaignNotFound)?;

        campaign.creator.require_auth();

        if campaign.status != CampaignStatus::Active {
            return Err(ContractError::CampaignNotActive);
        }

        let current_ledger = env.ledger().sequence();
        if current_ledger > campaign.deadline_ledger {
            return Err(ContractError::DeadlinePassed);
        }

        let registry_client = SubscriptionRegistryClient::new(&env, &campaign.registry);
        let stats = registry_client.get_creator_stats(&campaign.creator);

        if stats.active_subscribers < campaign.target_active_subscribers
            || stats.lifetime_revenue < campaign.target_lifetime_revenue
        {
            return Err(ContractError::MilestoneNotMet);
        }

        campaign.status = CampaignStatus::Claimed;
        env.storage()
            .persistent()
            .set(&DataKey::Campaign(campaign_id), &campaign);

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
        let mut campaign: Campaign = env
            .storage()
            .persistent()
            .get(&DataKey::Campaign(campaign_id))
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
        env.storage()
            .persistent()
            .set(&DataKey::Campaign(campaign_id), &campaign);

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
