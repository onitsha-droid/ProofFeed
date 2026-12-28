//! ReputationStake — collateral and lightweight dispute contract for ProofFeed.
//!
//! ## Overview
//!
//! Creators can lock collateral (a "stake") as a trust signal visible to brands.
//! A brand can open a dispute against a creator's stake by submitting an evidence
//! reference.  A designated arbitrator resolves the dispute:
//!   - A successful resolution slashes the creator's stake (funds are burned /
//!     sent to a configurable destination — currently zeroed out as a placeholder
//!     until the stablecoin contract integration is finalised).
//!   - An unsuccessful resolution leaves the stake intact.
//!
//! After the configurable `cooldown_ledgers` have elapsed with no active or
//! resolved-in-creator's-favour disputes, the creator may withdraw their stake.
//!
//! ## Design decisions
//!
//! See `DESIGN.md` for a detailed explanation of the arbitration model and
//! explicit out-of-scope items.

#![no_std]

use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contracttype, token, Address, Env,
    String,
};

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// Default cooldown in ledgers before a stake can be withdrawn.
/// ~7 days at ~5 seconds per ledger ≈ 120_960 ledgers.
pub const DEFAULT_COOLDOWN_LEDGERS: u32 = 120_960;

/// Default dispute timeout in ledgers (~14 days at ~5s/ledger).
/// After this window, any open dispute may be permissionlessly expired via
/// `expire_dispute` so arbitrator inaction cannot freeze a creator's stake.
pub const DEFAULT_DISPUTE_TIMEOUT_LEDGERS: u32 = 241_920;

// Soroban TTL constants (~5s/ledger => 17_280 ledgers/day).
const INSTANCE_TTL_THRESHOLD: u32 = 17_280 * 7;
const INSTANCE_TTL_BUMP: u32 = 17_280 * 30;
const PERSISTENT_TTL_THRESHOLD: u32 = 17_280 * 30;
const PERSISTENT_TTL_BUMP: u32 = 17_280 * 180;

// ---------------------------------------------------------------------------
// Error type
// ---------------------------------------------------------------------------

/// All error conditions that the ReputationStake contract can return.
#[contracterror]
#[derive(Clone, Debug, PartialEq)]
pub enum ContractError {
    /// The contract has already been initialised; calling `initialize` again
    /// is not allowed.
    AlreadyInitialized = 1,

    /// The contract has not been initialised yet.
    NotInitialized = 2,

    /// The creator does not have an active stake.
    NoStake = 3,

    /// The creator already has a stake; they must withdraw before staking again.
    AlreadyStaked = 4,

    /// Withdrawal attempted before the cooldown period has elapsed.
    CooldownNotElapsed = 5,

    /// Withdrawal blocked because there is at least one open dispute against
    /// this creator.
    DisputeActive = 6,

    /// The dispute ID provided does not exist.
    DisputeNotFound = 7,

    /// The caller is not the designated arbitrator.
    NotArbitrator = 8,

    /// The dispute has already been resolved; calling `resolve_dispute` again
    /// is not allowed.
    DisputeAlreadyResolved = 9,

    /// The stake amount must be greater than zero.
    ZeroStake = 10,

    /// The dispute bond must be non-negative.
    InvalidBond = 11,

    /// The dispute timeout has not yet elapsed.
    DisputeNotExpired = 12,
}

// ---------------------------------------------------------------------------
// Storage key tags
// ---------------------------------------------------------------------------

/// Top-level storage key discriminants.
#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    /// Contract-level configuration, stored once at initialisation.
    Config,
    /// Per-creator staking record.  Key: creator Address.
    Stake(Address),
    /// Per-dispute record.  Key: dispute_id u32.
    Dispute(u32),
    /// Monotonically increasing counter used to assign dispute IDs.
    DisputeCounter,
}

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

/// Emitted when a creator stakes collateral.
#[contractevent]
pub struct StakeDeposited {
    pub creator: Address,
    /// Amount staked, in stablecoin base units.
    pub amount: i128,
    pub ledger: u32,
}

/// Emitted when a creator successfully withdraws their stake.
#[contractevent]
pub struct StakeWithdrawn {
    pub creator: Address,
    pub amount: i128,
    pub ledger: u32,
}

/// Emitted when a dispute is opened against a creator.
#[contractevent]
pub struct DisputeOpened {
    pub dispute_id: u32,
    pub creator: Address,
    pub disputer: Address,
    /// Short reference to off-chain evidence (hash, URL, IPFS CID, etc.).
    pub evidence_ref: String,
    pub ledger: u32,
}

/// Emitted when a dispute is resolved by the arbitrator.
#[contractevent]
pub struct DisputeResolved {
    pub dispute_id: u32,
    pub creator: Address,
    /// `true` = dispute upheld, creator's stake slashed.
    /// `false` = dispute rejected, stake preserved.
    pub slashed: bool,
    pub ledger: u32,
}

/// Emitted when a creator's stake is slashed after a successful dispute.
#[contractevent]
pub struct StakeSlashed {
    pub creator: Address,
    pub amount: i128,
    pub ledger: u32,
}

// ---------------------------------------------------------------------------
// Data structures
// ---------------------------------------------------------------------------

/// Outcome of a resolved dispute.
#[contracttype]
#[derive(Clone, Debug, PartialEq)]
pub enum DisputeOutcome {
    /// Dispute upheld — stake was slashed.
    Upheld,
    /// Dispute rejected — stake was preserved.
    Rejected,
}

/// Status of a dispute.
#[contracttype]
#[derive(Clone, Debug, PartialEq)]
pub enum DisputeStatus {
    /// Dispute is open and awaiting arbitration.
    Open,
    /// Dispute has been resolved with the given outcome.
    Resolved(DisputeOutcome),
}

/// Emitted when an open dispute expires without arbitrator resolution.
#[contractevent]
pub struct DisputeExpired {
    pub dispute_id: u32,
    pub creator: Address,
    pub disputer: Address,
    pub bond_refunded: i128,
    pub ledger: u32,
}

/// A dispute record stored on-chain.
#[contracttype]
#[derive(Clone, Debug, PartialEq)]
pub struct Dispute {
    pub id: u32,
    pub creator: Address,
    pub disputer: Address,
    /// Short reference to off-chain evidence (hash, URL, IPFS CID, etc.).
    pub evidence_ref: String,
    /// Ledger sequence number when the dispute was opened.
    pub opened_at: u32,
    /// Anti-griefing bond locked by the disputer when opening this dispute.
    pub bond_amount: i128,
    pub status: DisputeStatus,
}

/// Per-creator staking record.
#[contracttype]
#[derive(Clone, Debug, PartialEq)]
pub struct StakeRecord {
    /// Staked amount in stablecoin base units.
    pub amount: i128,
    /// Ledger sequence number when the most recent stake deposit was recorded.
    /// Used to enforce the withdrawal cooldown.
    pub staked_at: u32,
    /// Number of currently open disputes against this creator.
    /// Withdrawal is blocked while this is non-zero.
    pub open_disputes: u32,
    /// Number of disputes upheld (slashed) against this creator.
    pub slashed_count: u32,
}

/// Contract-level configuration, set once at initialisation.
#[contracttype]
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// The single address authorised to resolve disputes (the arbitrator).
    /// May be a Soroban multi-sig account.
    pub arbitrator: Address,
    /// Minimum number of ledgers that must pass after staking before a
    /// creator can withdraw, provided there are no open disputes.
    pub cooldown_ledgers: u32,
    /// Stablecoin / SAC token address used for collateral and dispute bonds.
    pub token: Address,
    /// Recipient address for slashed collateral and rejected dispute bonds.
    pub slash_recipient: Address,
    /// Required bond (in token base units) deposited by a disputer when
    /// calling `raise_dispute`. Refunded if upheld; slashed if rejected.
    pub dispute_bond: i128,
    /// Ledgers after which an unresolved dispute may be expired via
    /// `expire_dispute`.
    pub dispute_timeout_ledgers: u32,
}

// ---------------------------------------------------------------------------
// Contract
// ---------------------------------------------------------------------------

#[contract]
pub struct ReputationStake;

#[contractimpl]
impl ReputationStake {
    // -----------------------------------------------------------------------
    // initialize
    // -----------------------------------------------------------------------

    /// Initialise the contract with the designated arbitrator address,
    /// withdrawal cooldown period, collateral `token`, `slash_recipient`,
    /// anti-griefing `dispute_bond`, and `dispute_timeout_ledgers`.
    ///
    /// Must be called exactly once. Subsequent calls return
    /// [`ContractError::AlreadyInitialized`].
    pub fn initialize(
        env: Env,
        arbitrator: Address,
        cooldown_ledgers: u32,
        token: Address,
        slash_recipient: Address,
        dispute_bond: i128,
        dispute_timeout_ledgers: u32,
    ) -> Result<(), ContractError> {
        if env.storage().instance().has(&DataKey::Config) {
            return Err(ContractError::AlreadyInitialized);
        }
        if dispute_bond < 0 {
            return Err(ContractError::InvalidBond);
        }
        let config = Config {
            arbitrator,
            cooldown_ledgers,
            token,
            slash_recipient,
            dispute_bond,
            dispute_timeout_ledgers: if dispute_timeout_ledgers == 0 {
                DEFAULT_DISPUTE_TIMEOUT_LEDGERS
            } else {
                dispute_timeout_ledgers
            },
        };
        env.storage().instance().set(&DataKey::Config, &config);
        Self::bump_instance(&env);
        Ok(())
    }

    // -----------------------------------------------------------------------
    // stake
    // -----------------------------------------------------------------------

    /// Lock `amount` units of stablecoin collateral for `creator` in the
    /// contract's escrow account.
    ///
    /// The `creator` address must authorise this call.  The creator must not
    /// already have an active stake (call `withdraw` first to re-stake).
    ///
    /// Emits [`StakeDeposited`].
    ///
    /// # Errors
    ///
    /// - [`ContractError::NotInitialized`] — contract not yet set up.
    /// - [`ContractError::ZeroStake`] — amount must be greater than zero.
    /// - [`ContractError::AlreadyStaked`] — creator already has an active stake.
    pub fn stake(
        env: Env,
        creator: Address,
        amount: i128,
    ) -> Result<(), ContractError> {
        Self::require_initialized(&env)?;
        creator.require_auth();

        if amount <= 0 {
            return Err(ContractError::ZeroStake);
        }

        if env
            .storage()
            .persistent()
            .has(&DataKey::Stake(creator.clone()))
        {
            return Err(ContractError::AlreadyStaked);
        }

        let config = Self::load_config(&env);
        let token_client = token::Client::new(&env, &config.token);
        token_client.transfer(&creator, &env.current_contract_address(), &amount);

        let record = StakeRecord {
            amount,
            staked_at: env.ledger().sequence(),
            open_disputes: 0,
            slashed_count: 0,
        };
        let key = DataKey::Stake(creator.clone());
        env.storage().persistent().set(&key, &record);
        Self::bump_persistent(&env, &key);

        env.events().publish_event(&StakeDeposited {
            creator,
            amount,
            ledger: env.ledger().sequence(),
        });

        Ok(())
    }

    // -----------------------------------------------------------------------
    // withdraw
    // -----------------------------------------------------------------------

    /// Withdraw the creator's stake.
    ///
    /// Withdrawal is only permitted when:
    ///   1. The creator has an active stake.
    ///   2. At least `cooldown_ledgers` have elapsed since the stake was
    ///      deposited.
    ///   3. There are no currently open disputes against this creator.
    ///
    /// The `creator` address must authorise this call.
    ///
    /// Emits [`StakeWithdrawn`].
    ///
    /// # Errors
    ///
    /// - [`ContractError::NotInitialized`] — contract not yet set up.
    /// - [`ContractError::NoStake`] — creator has no stake to withdraw.
    /// - [`ContractError::CooldownNotElapsed`] — cooldown period has not passed.
    /// - [`ContractError::DisputeActive`] — there is at least one open dispute.
    ///
    /// # TODOs
    ///
    /// TODO(payment): transfer the staked amount from the contract's escrow
    ///   back to `creator`.
    pub fn withdraw(
        env: Env,
        creator: Address,
    ) -> Result<(), ContractError> {
        Self::require_initialized(&env)?;
        creator.require_auth();

        let config = Self::load_config(&env);
        let record: StakeRecord = env
            .storage()
            .persistent()
            .get(&DataKey::Stake(creator.clone()))
            .ok_or(ContractError::NoStake)?;

        // Guard: cooldown must have elapsed.
        let current = env.ledger().sequence();
        if current < record.staked_at.saturating_add(config.cooldown_ledgers) {
            return Err(ContractError::CooldownNotElapsed);
        }

        // Guard: no open disputes.
        if record.open_disputes > 0 {
            return Err(ContractError::DisputeActive);
        }

        let amount = record.amount;

        // Transfer escrowed collateral back to creator if > 0.
        if amount > 0 {
            let token_client = token::Client::new(&env, &config.token);
            token_client.transfer(&env.current_contract_address(), &creator, &amount);
        }

        // Remove the stake record.
        env.storage()
            .persistent()
            .remove(&DataKey::Stake(creator.clone()));

        env.events().publish_event(&StakeWithdrawn {
            creator,
            amount,
            ledger: current,
        });

        Ok(())
    }

    // -----------------------------------------------------------------------
    // raise_dispute
    // -----------------------------------------------------------------------

    /// Open a dispute against a creator's stake.
    ///
    /// The `disputer` must authorise this call and lock `config.dispute_bond`
    /// (if configured > 0) as an anti-griefing bond. The bond is refunded if
    /// the dispute is upheld or expires unresolved, and sent to
    /// `config.slash_recipient` if rejected.
    pub fn raise_dispute(
        env: Env,
        creator: Address,
        disputer: Address,
        evidence_ref: String,
    ) -> Result<u32, ContractError> {
        Self::require_initialized(&env)?;
        disputer.require_auth();

        let config = Self::load_config(&env);

        // Guard: creator must have an active stake.
        let stake_key = DataKey::Stake(creator.clone());
        let mut record: StakeRecord = env
            .storage()
            .persistent()
            .get(&stake_key)
            .ok_or(ContractError::NoStake)?;

        // Collect anti-griefing bond from disputer if configured.
        let bond_amount = config.dispute_bond;
        if bond_amount > 0 {
            let token_client = token::Client::new(&env, &config.token);
            token_client.transfer(&disputer, &env.current_contract_address(), &bond_amount);
        }

        // Assign a new dispute ID.
        let dispute_id: u32 = env
            .storage()
            .instance()
            .get(&DataKey::DisputeCounter)
            .unwrap_or(0u32);
        let next_id = dispute_id.saturating_add(1);
        env.storage()
            .instance()
            .set(&DataKey::DisputeCounter, &next_id);
        Self::bump_instance(&env);

        let current = env.ledger().sequence();

        let dispute = Dispute {
            id: dispute_id,
            creator: creator.clone(),
            disputer: disputer.clone(),
            evidence_ref: evidence_ref.clone(),
            opened_at: current,
            bond_amount,
            status: DisputeStatus::Open,
        };
        let dispute_key = DataKey::Dispute(dispute_id);
        env.storage().persistent().set(&dispute_key, &dispute);
        Self::bump_persistent(&env, &dispute_key);

        // Increment open dispute count on the stake record.
        record.open_disputes = record.open_disputes.saturating_add(1);
        env.storage().persistent().set(&stake_key, &record);
        Self::bump_persistent(&env, &stake_key);

        env.events().publish_event(&DisputeOpened {
            dispute_id,
            creator,
            disputer,
            evidence_ref,
            ledger: current,
        });

        Ok(dispute_id)
    }

    // -----------------------------------------------------------------------
    // resolve_dispute
    // -----------------------------------------------------------------------

    /// Resolve a dispute.
    ///
    /// Only the designated arbitrator may call this function.
    /// - `slash = true`: upholds the dispute, slashes the creator's stake to
    ///   `slash_recipient`, increments `slashed_count`, and refunds the
    ///   disputer's bond.
    /// - `slash = false`: rejects the dispute, preserves the creator's stake,
    ///   and slashes the disputer's bond to `slash_recipient`.
    pub fn resolve_dispute(
        env: Env,
        dispute_id: u32,
        slash: bool,
    ) -> Result<(), ContractError> {
        Self::require_initialized(&env)?;

        let config = Self::load_config(&env);
        config.arbitrator.require_auth();

        let dispute_key = DataKey::Dispute(dispute_id);
        let mut dispute: Dispute = env
            .storage()
            .persistent()
            .get(&dispute_key)
            .ok_or(ContractError::DisputeNotFound)?;

        if dispute.status != DisputeStatus::Open {
            return Err(ContractError::DisputeAlreadyResolved);
        }

        let current = env.ledger().sequence();

        dispute.status = if slash {
            DisputeStatus::Resolved(DisputeOutcome::Upheld)
        } else {
            DisputeStatus::Resolved(DisputeOutcome::Rejected)
        };
        env.storage().persistent().set(&dispute_key, &dispute);
        Self::bump_persistent(&env, &dispute_key);

        let token_client = token::Client::new(&env, &config.token);

        // Settle anti-griefing bond.
        if dispute.bond_amount > 0 {
            let bond_dest = if slash {
                &dispute.disputer
            } else {
                &config.slash_recipient
            };
            token_client.transfer(
                &env.current_contract_address(),
                bond_dest,
                &dispute.bond_amount,
            );
        }

        // Update creator stake record (if it still exists).
        let stake_key = DataKey::Stake(dispute.creator.clone());
        if let Some(mut record) = env
            .storage()
            .persistent()
            .get::<DataKey, StakeRecord>(&stake_key)
        {
            record.open_disputes = record.open_disputes.saturating_sub(1);

            if slash {
                let slashed_amount = record.amount;
                record.amount = 0;
                record.slashed_count = record.slashed_count.saturating_add(1);
                env.storage().persistent().set(&stake_key, &record);
                Self::bump_persistent(&env, &stake_key);

                if slashed_amount > 0 {
                    token_client.transfer(
                        &env.current_contract_address(),
                        &config.slash_recipient,
                        &slashed_amount,
                    );
                }

                env.events().publish_event(&StakeSlashed {
                    creator: dispute.creator.clone(),
                    amount: slashed_amount,
                    ledger: current,
                });
            } else {
                env.storage().persistent().set(&stake_key, &record);
                Self::bump_persistent(&env, &stake_key);
            }
        }

        env.events().publish_event(&DisputeResolved {
            dispute_id,
            creator: dispute.creator,
            slashed: slash,
            ledger: current,
        });

        Ok(())
    }

    // -----------------------------------------------------------------------
    // expire_dispute
    // -----------------------------------------------------------------------

    /// Permissionlessly expire an unresolved dispute once
    /// `config.dispute_timeout_ledgers` have elapsed since `opened_at`.
    /// Unblocks the creator's withdrawal and refunds the disputer's bond so
    /// arbitrator inaction cannot lock funds indefinitely.
    pub fn expire_dispute(env: Env, dispute_id: u32) -> Result<(), ContractError> {
        Self::require_initialized(&env)?;
        let config = Self::load_config(&env);

        let dispute_key = DataKey::Dispute(dispute_id);
        let mut dispute: Dispute = env
            .storage()
            .persistent()
            .get(&dispute_key)
            .ok_or(ContractError::DisputeNotFound)?;

        if dispute.status != DisputeStatus::Open {
            return Err(ContractError::DisputeAlreadyResolved);
        }

        let current = env.ledger().sequence();
        if current < dispute.opened_at.saturating_add(config.dispute_timeout_ledgers) {
            return Err(ContractError::DisputeNotExpired);
        }

        dispute.status = DisputeStatus::Resolved(DisputeOutcome::Rejected);
        env.storage().persistent().set(&dispute_key, &dispute);
        Self::bump_persistent(&env, &dispute_key);

        if dispute.bond_amount > 0 {
            let token_client = token::Client::new(&env, &config.token);
            token_client.transfer(
                &env.current_contract_address(),
                &dispute.disputer,
                &dispute.bond_amount,
            );
        }

        let stake_key = DataKey::Stake(dispute.creator.clone());
        if let Some(mut record) = env
            .storage()
            .persistent()
            .get::<DataKey, StakeRecord>(&stake_key)
        {
            record.open_disputes = record.open_disputes.saturating_sub(1);
            env.storage().persistent().set(&stake_key, &record);
            Self::bump_persistent(&env, &stake_key);
        }

        env.events().publish_event(&DisputeExpired {
            dispute_id,
            creator: dispute.creator,
            disputer: dispute.disputer,
            bond_refunded: dispute.bond_amount,
            ledger: current,
        });

        Ok(())
    }

    /// Return `true` if the creator has ever had a stake dispute upheld/slashed.
    /// Used by `SponsorshipEscrow` for cross-contract trust checks.
    pub fn is_slashed(env: Env, creator: Address) -> bool {
        env.storage()
            .persistent()
            .get::<DataKey, StakeRecord>(&DataKey::Stake(creator))
            .map(|r| r.slashed_count > 0)
            .unwrap_or(false)
    }

    // -----------------------------------------------------------------------
    // get_stake
    // -----------------------------------------------------------------------

    /// Return the staking record for a creator, or `None` if they have no
    /// active stake.
    pub fn get_stake(env: Env, creator: Address) -> Option<StakeRecord> {
        env.storage()
            .persistent()
            .get(&DataKey::Stake(creator))
    }

    // -----------------------------------------------------------------------
    // get_dispute
    // -----------------------------------------------------------------------

    /// Return the dispute record for a given `dispute_id`, or `None` if the
    /// ID is unknown.
    pub fn get_dispute(env: Env, dispute_id: u32) -> Option<Dispute> {
        env.storage()
            .persistent()
            .get(&DataKey::Dispute(dispute_id))
    }

    /// Return the contract configuration if initialised.
    pub fn get_config(env: Env) -> Result<Config, ContractError> {
        Self::require_initialized(&env)?;
        Ok(Self::load_config(&env))
    }

    // -----------------------------------------------------------------------
    // Internal helpers
    // -----------------------------------------------------------------------

    fn require_initialized(env: &Env) -> Result<(), ContractError> {
        if !env.storage().instance().has(&DataKey::Config) {
            return Err(ContractError::NotInitialized);
        }
        Ok(())
    }

    fn load_config(env: &Env) -> Config {
        let cfg = env
            .storage()
            .instance()
            .get(&DataKey::Config)
            .expect("contract not initialized");
        Self::bump_instance(env);
        cfg
    }

    fn bump_instance(env: &Env) {
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_BUMP);
    }

    fn bump_persistent(env: &Env, key: &DataKey) {
        env.storage()
            .persistent()
            .extend_ttl(key, PERSISTENT_TTL_THRESHOLD, PERSISTENT_TTL_BUMP);
    }
}

mod tests;
