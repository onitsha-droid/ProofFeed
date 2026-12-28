/**
 * EscrowClaimPanel.tsx
 *
 * Allows a creator to claim a funded SponsorshipEscrow campaign payout once
 * their net-new on-chain subscriber / revenue growth meets the campaign
 * milestones.
 */

import React, { useState } from 'react';
import { useWalletContext } from '../App';
import { claimSponsorshipCampaign } from '../lib/contract';

export default function EscrowClaimPanel(): React.ReactElement {
  const { address, kit } = useWalletContext();
  const [campaignId, setCampaignId] = useState('0');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [txHash, setTxHash] = useState<string | null>(null);

  const handleClaim = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!address) return;
    setBusy(true);
    setError(null);
    setTxHash(null);
    try {
      const hash = await claimSponsorshipCampaign(kit, address, Number(campaignId));
      setTxHash(hash);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div
      style={{
        background: 'var(--color-surface)',
        border: '1px solid var(--color-border)',
        borderRadius: 'var(--radius)',
        padding: '1.5rem',
        marginBottom: '2rem',
      }}
    >
      <div style={{ fontSize: '1.1rem', fontWeight: 600, marginBottom: '0.5rem' }}>
        Claim Sponsorship Escrow
      </div>
      <p style={{ color: 'var(--color-muted)', fontSize: '0.875rem', marginBottom: '1rem' }}>
        Once your net-new on-chain growth hits a sponsor&apos;s milestone targets,
        claim the escrowed USDC payout directly to your connected wallet.
      </p>

      <form
        onSubmit={(e) => void handleClaim(e)}
        style={{ display: 'flex', gap: '0.75rem', alignItems: 'flex-end', flexWrap: 'wrap' }}
      >
        <label style={{ display: 'flex', flexDirection: 'column', gap: '0.25rem' }}>
          <span style={{ fontSize: '0.75rem', color: 'var(--color-muted)' }}>Campaign ID</span>
          <input
            type="number"
            min="0"
            value={campaignId}
            onChange={(e) => setCampaignId(e.target.value)}
            required
            style={{
              width: '110px',
              padding: '0.5rem 0.65rem',
              borderRadius: 'var(--radius)',
              border: '1px solid var(--color-border)',
              background: 'var(--color-bg)',
              color: 'var(--color-text)',
            }}
          />
        </label>
        <button
          type="submit"
          disabled={busy || !address}
          style={{
            padding: '0.55rem 1.1rem',
            borderRadius: 'var(--radius)',
            border: 'none',
            background: 'var(--color-accent)',
            color: '#fff',
            fontWeight: 600,
            cursor: busy ? 'wait' : 'pointer',
            opacity: busy ? 0.7 : 1,
          }}
        >
          {busy ? 'Claiming…' : 'Claim Payout'}
        </button>
      </form>

      {error && (
        <p style={{ marginTop: '0.75rem', fontSize: '0.8rem', color: 'var(--color-danger)' }}>
          {error}
        </p>
      )}
      {txHash && (
        <p style={{ marginTop: '0.75rem', fontSize: '0.8rem', color: 'var(--color-success)' }}>
          Claim submitted! Tx: <code>{txHash}</code>
        </p>
      )}
    </div>
  );
}
