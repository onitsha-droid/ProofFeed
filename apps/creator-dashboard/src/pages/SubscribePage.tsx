import React, { useEffect, useState } from 'react';
import { useParams } from 'react-router-dom';
import { useWalletContext } from '../App';
import {
  cancelSubscription,
  getCreatorTiers,
  renewSubscription,
  subscribeToCreator,
  Tier,
} from '../lib/contract';

function formatUsdc(stroops: bigint): string {
  const whole = stroops / 10_000_000n;
  const cents = (stroops % 10_000_000n).toString().padStart(7, '0').slice(0, 2);
  return `${whole}.${cents}`;
}

export default function SubscribePage(): React.ReactElement {
  const { address: creatorAddress = '' } = useParams<{ address: string }>();
  const { isConnected, address: subscriberAddress, connect, kit } = useWalletContext();

  const [tiers, setTiers] = useState<Tier[]>([]);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [status, setStatus] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    getCreatorTiers(creatorAddress)
      .then((res) => {
        if (!cancelled) setTiers(res);
      })
      .catch((err) => {
        if (!cancelled) setError(err instanceof Error ? err.message : 'Failed to load tiers');
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [creatorAddress]);

  async function handleAction(action: () => Promise<string>, label: string) {
    setBusy(true);
    setError(null);
    setStatus(null);
    try {
      const txHash = await action();
      setStatus(`${label} confirmed! Tx: ${txHash}`);
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Transaction failed');
    } finally {
      setBusy(false);
    }
  }

  return (
    <div style={{ maxWidth: 680, margin: '48px auto', padding: '0 20px' }}>
      <h1 style={{ fontSize: '1.5rem', fontWeight: 700, marginBottom: 6 }}>
        Subscribe on Stellar
      </h1>
      <p style={{ fontSize: '0.85rem', color: 'var(--color-text-muted)', wordBreak: 'break-all', marginBottom: 24 }}>
        Creator: {creatorAddress}
      </p>

      {!isConnected && (
        <div style={{ marginBottom: 24 }}>
          <button
            onClick={() => void connect()}
            disabled={busy}
            style={{
              padding: '10px 18px',
              background: 'var(--color-accent)',
              color: '#fff',
              border: 'none',
              borderRadius: 6,
              cursor: 'pointer',
              fontWeight: 600,
            }}
          >
            Connect Stellar Wallet to Subscribe
          </button>
        </div>
      )}

      {loading && <p>Loading on-chain subscription tiers…</p>}

      {!loading && tiers.length === 0 && (
        <p style={{ color: 'var(--color-text-muted)' }}>
          No tiers found on-chain for this creator yet.
        </p>
      )}

      <div style={{ display: 'grid', gap: 14, marginBottom: 24 }}>
        {tiers.map((tier) => (
          <div
            key={tier.id}
            style={{
              display: 'flex',
              justifyContent: 'space-between',
              alignItems: 'center',
              padding: 18,
              border: '1px solid var(--color-border)',
              borderRadius: 8,
              background: 'var(--color-surface)',
            }}
          >
            <div>
              <div style={{ fontWeight: 600 }}>{tier.name}</div>
              <div style={{ fontSize: '0.9rem', color: 'var(--color-text-muted)' }}>
                ${formatUsdc(tier.price)} USDC / period
              </div>
            </div>
            <button
              disabled={!isConnected || !kit || !subscriberAddress || busy}
              onClick={() =>
                kit &&
                subscriberAddress &&
                void handleAction(
                  () => subscribeToCreator(kit, subscriberAddress, creatorAddress, tier.id),
                  `Subscription (${tier.name})`
                )
              }
              style={{
                padding: '8px 16px',
                background: 'var(--color-accent)',
                color: '#fff',
                border: 'none',
                borderRadius: 6,
                cursor: isConnected && !busy ? 'pointer' : 'not-allowed',
                opacity: isConnected && !busy ? 1 : 0.6,
                fontWeight: 600,
              }}
            >
              Subscribe
            </button>
          </div>
        ))}
      </div>

      {isConnected && kit && subscriberAddress && (
        <div style={{ display: 'flex', gap: 12, marginBottom: 20 }}>
          <button
            disabled={busy}
            onClick={() =>
              void handleAction(
                () => renewSubscription(kit, subscriberAddress, creatorAddress),
                'Renewal'
              )
            }
            style={{ padding: '8px 14px', borderRadius: 6, cursor: 'pointer' }}
          >
            Renew Subscription
          </button>
          <button
            disabled={busy}
            onClick={() =>
              void handleAction(
                () => cancelSubscription(kit, subscriberAddress, creatorAddress),
                'Cancellation'
              )
            }
            style={{ padding: '8px 14px', borderRadius: 6, cursor: 'pointer' }}
          >
            Cancel Subscription
          </button>
        </div>
      )}

      {status && (
        <p style={{ color: 'var(--color-verified)', fontSize: '0.9rem', wordBreak: 'break-all' }}>
          {status}
        </p>
      )}
      {error && (
        <p style={{ color: 'var(--color-danger)', fontSize: '0.9rem' }}>
          {error}
        </p>
      )}
    </div>
  );
}
