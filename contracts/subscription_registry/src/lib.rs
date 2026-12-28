//! SubscriptionRegistry — core ProofFeed Soroban contract.
//!
//! Responsibilities (from README.md "Smart Contract Design"):
//!   • Register creators and their subscription tiers/pricing.
//!   • Accept subscription and pay-per-unlock payments in a supported stablecoin.
//!   • Emit structured events for every payment: subscriber, creator, amount,
//!     timestamp, is_renewal.
//!   • Track per-creator aggregate state: active subscriber count, lifetime
//!     revenue, churn events.
//!
//! ## Access Control
//!
//! Every mutating function requires the relevant address to authorise the call
//! via `Address::require_auth()`:
//!   - `register_creator`: the `creator` address must authorise.
//!   - `subscribe` / `renew` / `cancel`: the `subscriber` address must
//!     authorise.
//!
//! ## Error Handling
//!
//! All invalid-state conditions are surfaced through [`ContractError`], which
//! is encoded as a `u32` in the Soroban error-type ABI so callers can pattern-
//! match the error code without inspecting strings.

#![no_std]

use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contracttype, token, vec, Address, Env,
    Vec,
};

/// Default minimum interval (seconds) between renewals for the same
/// (subscriber, creator) pair (~29 days).
pub const DEFAULT_RENEWAL_COOLDOWN_SECS: u64 = 2_505_600;

/// Default active period for a subscription (~31 days).
pub const DEFAULT_SUBSCRIPTION_PERIOD_SECS: u64 = 2_678_400;

/// Grace window added on top of a non-zero renewal cooldown to derive the
/// subscription active period (2 days).
pub const RENEWAL_GRACE_SECS: u64 = 172_800;

/// Maximum number of payment records retained per (subscriber, creator) pair
/// in on-chain persistent storage. The complete unbounded history is emitted
/// via `PaymentRecorded` events for off-chain indexers.
pub const MAX_STORED_HISTORY: u32 = 24;

// Soroban TTL constants (~5s/ledger => 17_280 ledgers/day).
const INSTANCE_TTL_THRESHOLD: u32 = 17_280 * 7;   // 7 days
const INSTANCE_TTL_BUMP: u32 = 17_280 * 30;       // 30 days
const PERSISTENT_TTL_THRESHOLD: u32 = 17_280 * 30; // 30 days
const PERSISTENT_TTL_BUMP: u32 = 17_280 * 180;     // 180 days

// ---------------------------------------------------------------------------
// Error type
// ---------------------------------------------------------------------------

/// All error conditions that the SubscriptionRegistry contract can return.
///
/// Variants are assigned stable `u32` codes so off-chain tooling can map them
/// to human-readable messages without depending on the contract binary.
#[contracterror]
#[derive(Clone, Debug, PartialEq)]
pub enum ContractError {
    /// The creator address has no registered tiers; they must call
    /// `register_creator` first.
    CreatorNotFound = 1,

    /// The `tier_id` supplied to `subscribe` does not match any tier in the
    /// creator's registered tier list.
    TierNotFound = 2,

    /// The subscriber already has an active subscription to this creator (i.e.
    /// a payment history entry exists with `is_renewal = false` and no
    /// subsequent cancellation).
    AlreadySubscribed = 3,

    /// `renew` was called but the subscriber has no prior payment history with
    /// this creator, so there is nothing to renew.
    NoSubscriptionToRenew = 4,

    /// The contract has already been initialised.
    AlreadyInitialized = 5,

    /// The contract has not been initialised yet.
    NotInitialized = 6,

    /// A tier was supplied with a non-positive price.
    InvalidTierPrice = 7,

    /// `renew` was called before the renewal cooldown window elapsed.
    RenewalTooEarly = 8,

    /// `renew` was called for a cancelled/inactive subscription.
    SubscriptionNotActive = 9,

    /// Prepaid subscription `periods` must be between 1 and 12.
    InvalidPeriods = 10,
}

// ---------------------------------------------------------------------------
// Storage key tags
// ---------------------------------------------------------------------------

/// Top-level storage key discriminants.
#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    /// Contract-level configuration (payment token, renewal cooldown).
    Config,
    /// Per-creator aggregate stats.  Key: creator Address.
    CreatorStats(Address),
    /// Per-creator tier list.  Key: creator Address.
    Tiers(Address),
    /// Per-(subscriber, creator) payment history.  Key: (subscriber, creator).
    PaymentHistory(Address, Address),
    /// Active subscription flag per (subscriber, creator).
    /// `true` when the subscriber has an active (non-cancelled) subscription.
    ActiveSub(Address, Address),
    /// Expiration timestamp (Unix seconds) for a (subscriber, creator) pair.
    /// Subscriptions older than this timestamp are treated as lapsed.
    SubExpiresAt(Address, Address),
}

/// Contract-level configuration stored in instance storage.
#[contracttype]
#[derive(Clone, Debug, PartialEq)]
pub struct RegistryConfig {
    /// Stablecoin / Stellar Asset Contract address used for payments.
    pub token: Address,
    /// Minimum seconds required between consecutive payments/renewals.
    pub renewal_cooldown_secs: u64,
}

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

/// Emitted by `register_creator`.
#[contractevent]
pub struct CreatorRegistered {
    pub creator: Address,
    pub tier_count: u32,
}

/// Emitted by `subscribe` and `renew`.
///
/// This is the primary event consumed by the ProofFeed indexer
/// (README.md "Architecture") to build retention curves, lifetime revenue
/// aggregates, and payment entropy scores.
///
/// Fields match the README.md event schema exactly:
///   subscriber, creator, amount, timestamp, is_renewal.
#[contractevent]
pub struct PaymentRecorded {
    /// The wallet that paid.
    pub subscriber: Address,
    /// The creator being subscribed to.
    pub creator: Address,
    /// Payment amount in stablecoin base units (e.g. stroops for USDC-on-Stellar).
    pub amount: i128,
    /// Ledger timestamp at the time of the call (seconds since Unix epoch).
    pub timestamp: u64,
    /// `false` for an initial subscription, `true` for a renewal.
    pub is_renewal: bool,
}

/// Emitted by `cancel`.
#[contractevent]
pub struct SubscriptionCancelled {
    pub subscriber: Address,
    pub creator: Address,
    /// Ledger timestamp at the time of cancellation.
    pub timestamp: u64,
}

// ---------------------------------------------------------------------------
// Public data structures
// ---------------------------------------------------------------------------

/// A subscription tier defined by a creator.
#[contracttype]
#[derive(Clone, Debug, PartialEq)]
pub struct Tier {
    /// Monotonic identifier assigned by the creator at registration time.
    pub id: u32,
    /// Price per period, denominated in the stablecoin's smallest unit
    /// (e.g. stroops for USDC-on-Stellar).
    pub price: i128,
    /// Human-readable label (e.g. "Basic", "Pro").
    pub name: soroban_sdk::Symbol,
}

/// Per-creator aggregate state stored on-chain.
///
/// Fields map directly to README.md "Smart Contract Design":
///   "active subscriber count, lifetime revenue, churn events".
#[contracttype]
#[derive(Clone, Debug, PartialEq)]
pub struct CreatorStats {
    /// Number of subscribers who are currently active (subscribed but not
    /// cancelled).
    pub active_subscribers: u32,
    /// Sum of all payment amounts ever received, in stablecoin base units.
    pub lifetime_revenue: i128,
    /// Number of cancel events recorded against this creator.
    pub churn_events: u32,
}

/// An individual payment record stored in a subscriber's history for a given
/// creator.
///
/// Fields match the README.md event schema:
///   subscriber, creator, amount, timestamp, is_renewal.
#[contracttype]
#[derive(Clone, Debug, PartialEq)]
pub struct PaymentEvent {
    pub subscriber: Address,
    pub creator: Address,
    /// Payment amount in stablecoin base units.
    pub amount: i128,
    /// Ledger timestamp (seconds since Unix epoch) at the time of the call.
    pub timestamp: u64,
    /// `false` for an initial subscription, `true` for a renewal.
    pub is_renewal: bool,
}

// ---------------------------------------------------------------------------
// Contract
// ---------------------------------------------------------------------------

#[contract]
pub struct SubscriptionRegistry;

#[contractimpl]
impl SubscriptionRegistry {
    // -----------------------------------------------------------------------
    // initialize
    // -----------------------------------------------------------------------

    /// Initialise the contract with the payment `token` (e.g. USDC SAC) and
    /// `renewal_cooldown_secs` (minimum seconds between renewals).
    pub fn initialize(
        env: Env,
        token: Address,
        renewal_cooldown_secs: u64,
    ) -> Result<(), ContractError> {
        if env.storage().instance().has(&DataKey::Config) {
            return Err(ContractError::AlreadyInitialized);
        }
        let config = RegistryConfig {
            token,
            renewal_cooldown_secs,
        };
        env.storage().instance().set(&DataKey::Config, &config);
        Self::bump_instance(&env);
        Ok(())
    }

    // -----------------------------------------------------------------------
    // register_creator
    // -----------------------------------------------------------------------

    /// Register a creator and their initial set of subscription tiers.
    ///
    /// The `creator` address must authorise this call — it is not possible
    /// for a third party to register on behalf of a creator.
    ///
    /// Overwrites any previously registered tier list for the same creator.
    /// If the creator has no existing [`CreatorStats`] record, one is created
    /// with all counters zeroed.  A re-registration does NOT reset counters.
    ///
    /// Emits [`CreatorRegistered`].
    ///
    /// # Errors
    ///
    /// - [`ContractError::InvalidTierPrice`] — any tier has `price <= 0`.
    pub fn register_creator(
        env: Env,
        creator: Address,
        tiers: Vec<Tier>,
    ) -> Result<(), ContractError> {
        // Access control: only the creator themselves may register.
        creator.require_auth();

        for i in 0..tiers.len() {
            if tiers.get(i).unwrap().price <= 0 {
                return Err(ContractError::InvalidTierPrice);
            }
        }

        let tier_count = tiers.len();

        // Persist the tier list.
        env.storage()
            .persistent()
            .set(&DataKey::Tiers(creator.clone()), &tiers);

        // Initialise stats only if they don't exist yet so a re-registration
        // doesn't reset counters.
        if !env
            .storage()
            .persistent()
            .has(&DataKey::CreatorStats(creator.clone()))
        {
            let stats = CreatorStats {
                active_subscribers: 0,
                lifetime_revenue: 0,
                churn_events: 0,
            };
            env.storage()
                .persistent()
                .set(&DataKey::CreatorStats(creator.clone()), &stats);
        }

        env.events().publish_event(&CreatorRegistered {
            creator,
            tier_count,
        });

        Ok(())
    }

    // -----------------------------------------------------------------------
    // subscribe
    // -----------------------------------------------------------------------

    /// Record a new subscription from `subscriber` to `creator` under
    /// `tier_id` and transfer the tier price in the configured stablecoin.
    ///
    /// The `subscriber` address must authorise this call.
    ///
    /// Emits a [`PaymentRecorded`] event with `is_renewal = false`.
    /// Increments `active_subscribers` and `lifetime_revenue` in
    /// [`CreatorStats`].
    ///
    /// # Errors
    ///
    /// - [`ContractError::NotInitialized`] — `initialize` has not been called.
    /// - [`ContractError::CreatorNotFound`] — the creator has never called
    ///   `register_creator`.
    /// - [`ContractError::TierNotFound`] — `tier_id` does not exist in the
    ///   creator's current tier list.
    /// - [`ContractError::AlreadySubscribed`] — the subscriber already has an
    ///   active subscription to this creator.
    pub fn subscribe(
        env: Env,
        subscriber: Address,
        creator: Address,
        tier_id: u32,
    ) -> Result<(), ContractError> {
        Self::subscribe_periods(env, subscriber, creator, tier_id, 1)
    }

    /// Subscribe for `periods` (1–12) billing cycles paid upfront in a single
    /// stablecoin transfer so fans do not need to manually renew every month.
    pub fn subscribe_periods(
        env: Env,
        subscriber: Address,
        creator: Address,
        tier_id: u32,
        periods: u32,
    ) -> Result<(), ContractError> {
        // Access control: only the subscriber themselves may subscribe.
        subscriber.require_auth();

        if periods == 0 || periods > 12 {
            return Err(ContractError::InvalidPeriods);
        }

        let config = Self::load_config(&env)?;
        let period_secs = Self::subscription_period_secs(&config);

        // Guard: creator must be registered.
        let tiers_key = DataKey::Tiers(creator.clone());
        if !env.storage().persistent().has(&tiers_key) {
            return Err(ContractError::CreatorNotFound);
        }
        Self::bump_persistent(&env, &tiers_key);

        // Guard: tier must exist and retrieve its price.
        let unit_price = Self::tier_price(&env, &creator, tier_id)
            .ok_or(ContractError::TierNotFound)?;
        let amount = unit_price.saturating_mul(periods as i128);

        let timestamp = env.ledger().timestamp();
        let active_key = DataKey::ActiveSub(subscriber.clone(), creator.clone());
        let expires_key = DataKey::SubExpiresAt(subscriber.clone(), creator.clone());

        // Guard: no duplicate *currently active & unexpired* subscription.
        let already_active: bool = env
            .storage()
            .persistent()
            .get(&active_key)
            .unwrap_or(false);
        let prev_expires_at: u64 = env
            .storage()
            .persistent()
            .get(&expires_key)
            .unwrap_or(0u64);
        let was_live = already_active && (prev_expires_at == 0 || timestamp <= prev_expires_at);
        if was_live {
            return Err(ContractError::AlreadySubscribed);
        }

        // Settle stablecoin payment on-chain from subscriber to creator.
        let token_client = token::Client::new(&env, &config.token);
        token_client.transfer(&subscriber, &creator, &amount);

        // Mark subscription as active for `periods` billing cycles.
        let new_expires_at = timestamp.saturating_add(period_secs.saturating_mul(periods as u64));
        env.storage().persistent().set(&active_key, &true);
        env.storage().persistent().set(&expires_key, &new_expires_at);
        Self::bump_persistent(&env, &active_key);
        Self::bump_persistent(&env, &expires_key);

        // Record payment event in bounded subscriber history.
        // Note: store `unit_price` in PaymentEvent? No — match emitted PaymentRecorded
        // amount so off-chain and on-chain revenue stay identical.
        let event = PaymentEvent {
            subscriber: subscriber.clone(),
            creator: creator.clone(),
            amount,
            timestamp,
            is_renewal: false,
        };
        Self::append_payment_event(&env, &subscriber, &creator, event);

        // Update creator aggregate stats.
        // Only increment active_subscribers if the previous record wasn't
        // already counted (i.e. new subscriber or previously cancelled).
        // If a lapsed subscriber re-subscribes without calling cancel first,
        // they remain counted once.
        let mut stats = Self::load_or_default_stats(&env, &creator);
        if !already_active {
            stats.active_subscribers = stats.active_subscribers.saturating_add(1);
        }
        stats.lifetime_revenue = stats.lifetime_revenue.saturating_add(amount);
        let stats_key = DataKey::CreatorStats(creator.clone());
        env.storage().persistent().set(&stats_key, &stats);
        Self::bump_persistent(&env, &stats_key);

        // Emit on-chain event (README: subscriber, creator, amount, timestamp,
        // is_renewal).
        env.events().publish_event(&PaymentRecorded {
            subscriber,
            creator,
            amount,
            timestamp,
            is_renewal: false,
        });

        Ok(())
    }

    // -----------------------------------------------------------------------
    // renew
    // -----------------------------------------------------------------------

    /// Record a subscription renewal for an existing subscriber/creator pair
    /// and transfer the renewal amount in the configured stablecoin.
    ///
    /// The `subscriber` address must authorise this call.
    ///
    /// Emits a [`PaymentRecorded`] event with `is_renewal = true`.
    /// Adds to `lifetime_revenue`; does NOT change `active_subscribers`
    /// because the subscriber is already counted as active.
    ///
    /// The renewal amount is taken from the subscriber's most recent payment
    /// entry, so the price always matches the tier the subscriber is on.
    ///
    /// # Errors
    ///
    /// - [`ContractError::NotInitialized`] — `initialize` has not been called.
    /// - [`ContractError::NoSubscriptionToRenew`] — the subscriber has no
    ///   payment history with this creator (they must call `subscribe` first).
    /// - [`ContractError::SubscriptionNotActive`] — the subscription was
    ///   cancelled; the subscriber must call `subscribe` again.
    /// - [`ContractError::RenewalTooEarly`] — the renewal cooldown window has
    ///   not elapsed since the last payment.
    pub fn renew(
        env: Env,
        subscriber: Address,
        creator: Address,
    ) -> Result<(), ContractError> {
        // Access control: only the subscriber themselves may renew.
        subscriber.require_auth();

        let config = Self::load_config(&env)?;
        let period_secs = Self::subscription_period_secs(&config);

        // Derive renewal amount from the subscriber's most recent payment.
        let history = Self::load_history(&env, &subscriber, &creator);
        if history.is_empty() {
            return Err(ContractError::NoSubscriptionToRenew);
        }

        let active_key = DataKey::ActiveSub(subscriber.clone(), creator.clone());
        let is_active: bool = env
            .storage()
            .persistent()
            .get(&active_key)
            .unwrap_or(false);
        if !is_active {
            return Err(ContractError::SubscriptionNotActive);
        }

        let last_payment = history.get(history.len() - 1).unwrap();
        let amount = last_payment.amount;
        let timestamp = env.ledger().timestamp();

        if timestamp < last_payment.timestamp.saturating_add(config.renewal_cooldown_secs) {
            return Err(ContractError::RenewalTooEarly);
        }

        // Settle stablecoin renewal payment on-chain.
        let token_client = token::Client::new(&env, &config.token);
        token_client.transfer(&subscriber, &creator, &amount);

        // Extend subscription expiry window.
        let expires_key = DataKey::SubExpiresAt(subscriber.clone(), creator.clone());
        let new_expires_at = timestamp.saturating_add(period_secs);
        env.storage().persistent().set(&expires_key, &new_expires_at);
        Self::bump_persistent(&env, &active_key);
        Self::bump_persistent(&env, &expires_key);

        let event = PaymentEvent {
            subscriber: subscriber.clone(),
            creator: creator.clone(),
            amount,
            timestamp,
            is_renewal: true,
        };
        Self::append_payment_event(&env, &subscriber, &creator, event);

        // Only update revenue; active count stays the same.
        let mut stats = Self::load_or_default_stats(&env, &creator);
        stats.lifetime_revenue = stats.lifetime_revenue.saturating_add(amount);
        let stats_key = DataKey::CreatorStats(creator.clone());
        env.storage().persistent().set(&stats_key, &stats);
        Self::bump_persistent(&env, &stats_key);

        env.events().publish_event(&PaymentRecorded {
            subscriber,
            creator,
            amount,
            timestamp,
            is_renewal: true,
        });

        Ok(())
    }

    // -----------------------------------------------------------------------
    // cancel
    // -----------------------------------------------------------------------

    /// Record a subscription cancellation.
    ///
    /// The `subscriber` address must authorise this call.
    ///
    /// Decrements `active_subscribers` (floored at 0) and increments
    /// `churn_events` in [`CreatorStats`].  Clears the active-subscription
    /// flag so the subscriber may re-subscribe in future.
    ///
    /// Emits [`SubscriptionCancelled`].
    ///
    /// No money moves on cancel so no [`PaymentRecorded`] event is emitted.
    pub fn cancel(env: Env, subscriber: Address, creator: Address) {
        // Access control: only the subscriber themselves may cancel.
        subscriber.require_auth();

        let active_key = DataKey::ActiveSub(subscriber.clone(), creator.clone());
        let expires_key = DataKey::SubExpiresAt(subscriber.clone(), creator.clone());
        let was_active: bool = env
            .storage()
            .persistent()
            .get(&active_key)
            .unwrap_or(false);

        // Clear active-subscription flag and expiry.
        env.storage().persistent().set(&active_key, &false);
        env.storage().persistent().remove(&expires_key);
        Self::bump_persistent(&env, &active_key);

        if was_active {
            let mut stats = Self::load_or_default_stats(&env, &creator);
            stats.active_subscribers = stats.active_subscribers.saturating_sub(1);
            stats.churn_events = stats.churn_events.saturating_add(1);
            let stats_key = DataKey::CreatorStats(creator.clone());
            env.storage().persistent().set(&stats_key, &stats);
            Self::bump_persistent(&env, &stats_key);
        }

        env.events().publish_event(&SubscriptionCancelled {
            subscriber,
            creator,
            timestamp: env.ledger().timestamp(),
        });
    }

    // -----------------------------------------------------------------------
    // View helpers
    // -----------------------------------------------------------------------

    /// Return the configured payment token address.
    pub fn get_token(env: Env) -> Result<Address, ContractError> {
        Ok(Self::load_config(&env)?.token)
    }

    /// Return `true` when `(subscriber, creator)` has an active AND unexpired
    /// subscription as of the current ledger timestamp.
    pub fn is_subscription_active(
        env: Env,
        subscriber: Address,
        creator: Address,
    ) -> bool {
        let active: bool = env
            .storage()
            .persistent()
            .get(&DataKey::ActiveSub(subscriber.clone(), creator.clone()))
            .unwrap_or(false);
        if !active {
            return false;
        }
        let expires_at: u64 = env
            .storage()
            .persistent()
            .get(&DataKey::SubExpiresAt(subscriber, creator))
            .unwrap_or(0u64);
        expires_at == 0 || env.ledger().timestamp() <= expires_at
    }

    /// Return the registered tiers for a creator (empty if unregistered).
    pub fn get_tiers(env: Env, creator: Address) -> Vec<Tier> {
        env.storage()
            .persistent()
            .get(&DataKey::Tiers(creator))
            .unwrap_or_else(|| vec![&env])
    }

    // -----------------------------------------------------------------------
    // get_creator_stats
    // -----------------------------------------------------------------------

    /// Return the current aggregate stats for a creator.
    ///
    /// Returns a zeroed [`CreatorStats`] if the creator has never been
    /// registered (caller should treat this as "not found").
    pub fn get_creator_stats(env: Env, creator: Address) -> CreatorStats {
        Self::load_or_default_stats(&env, &creator)
    }

    // -----------------------------------------------------------------------
    // get_subscriber_history
    // -----------------------------------------------------------------------

    /// Return all recorded [`PaymentEvent`]s for a (subscriber, creator) pair,
    /// ordered from oldest to newest.
    ///
    /// Returns an empty list if no history exists.
    pub fn get_subscriber_history(
        env: Env,
        subscriber: Address,
        creator: Address,
    ) -> Vec<PaymentEvent> {
        Self::load_history(&env, &subscriber, &creator)
    }

    // -----------------------------------------------------------------------
    // Internal helpers
    // -----------------------------------------------------------------------

    fn load_config(env: &Env) -> Result<RegistryConfig, ContractError> {
        let cfg = env
            .storage()
            .instance()
            .get(&DataKey::Config)
            .ok_or(ContractError::NotInitialized)?;
        Self::bump_instance(env);
        Ok(cfg)
    }

    fn subscription_period_secs(config: &RegistryConfig) -> u64 {
        if config.renewal_cooldown_secs > 0 {
            config
                .renewal_cooldown_secs
                .saturating_add(RENEWAL_GRACE_SECS)
        } else {
            DEFAULT_SUBSCRIPTION_PERIOD_SECS
        }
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

    fn load_or_default_stats(env: &Env, creator: &Address) -> CreatorStats {
        env.storage()
            .persistent()
            .get(&DataKey::CreatorStats(creator.clone()))
            .unwrap_or(CreatorStats {
                active_subscribers: 0,
                lifetime_revenue: 0,
                churn_events: 0,
            })
    }

    fn load_history(
        env: &Env,
        subscriber: &Address,
        creator: &Address,
    ) -> Vec<PaymentEvent> {
        env.storage()
            .persistent()
            .get(&DataKey::PaymentHistory(
                subscriber.clone(),
                creator.clone(),
            ))
            .unwrap_or_else(|| vec![env])
    }

    fn append_payment_event(
        env: &Env,
        subscriber: &Address,
        creator: &Address,
        event: PaymentEvent,
    ) {
        let mut history = Self::load_history(env, subscriber, creator);
        history.push_back(event);
        while history.len() > MAX_STORED_HISTORY {
            history.remove(0);
        }
        let key = DataKey::PaymentHistory(subscriber.clone(), creator.clone());
        env.storage().persistent().set(&key, &history);
        Self::bump_persistent(env, &key);
    }

    /// Look up the price for a given `tier_id`.
    ///
    /// Returns `Some(price)` if the tier exists, `None` otherwise.
    fn tier_price(env: &Env, creator: &Address, tier_id: u32) -> Option<i128> {
        let tiers: Vec<Tier> = env
            .storage()
            .persistent()
            .get(&DataKey::Tiers(creator.clone()))
            .unwrap_or_else(|| vec![env]);

        for i in 0..tiers.len() {
            let tier = tiers.get(i).unwrap();
            if tier.id == tier_id {
                return Some(tier.price);
            }
        }
        None
    }
}

mod tests;
