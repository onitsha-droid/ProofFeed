/**
 * AnchorOfframp.tsx
 *
 * SEP-10 + SEP-24 local-currency withdrawal panel for creators.
 * Discovers any SEP-24 anchor via `stellar.toml` (defaults to
 * `testanchor.stellar.org` on testnet), signs the SEP-10 challenge with the
 * connected wallet, and opens the anchor's hosted withdrawal flow.
 */

import React, { useState } from 'react';
import { useWalletContext } from '../App';
import {
  DEFAULT_ANCHOR_ASSET_CODE,
  DEFAULT_ANCHOR_DOMAIN,
  startSep24Withdraw,
} from '../lib/anchor';

export default function AnchorOfframp(): React.ReactElement {
  const { address, kit } = useWalletContext();
  const [domain, setDomain] = useState(DEFAULT_ANCHOR_DOMAIN);
  const [assetCode, setAssetCode] = useState(DEFAULT_ANCHOR_ASSET_CODE);
  const [amount, setAmount] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [interactiveUrl, setInteractiveUrl] = useState<string | null>(null);

  const handleStart = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!address) return;
    setBusy(true);
    setError(null);
    setInteractiveUrl(null);
    try {
      const result = await startSep24Withdraw({
        domain: domain.trim(),
        assetCode: assetCode.trim(),
        account: address,
        kit,
        amount: amount.trim() || undefined,
      });
      setInteractiveUrl(result.url);
      window.open(result.url, '_blank', 'noopener,noreferrer');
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
        Withdraw to Local Currency (SEP-24 Anchor)
      </div>
      <p style={{ color: 'var(--color-muted)', fontSize: '0.875rem', marginBottom: '1rem' }}>
        Off-ramp your verified Stellar payouts directly through a regulated SEP-24
        anchor using SEP-10 wallet authentication.
      </p>

      <form
        onSubmit={(e) => void handleStart(e)}
        style={{ display: 'flex', flexWrap: 'wrap', gap: '0.75rem', alignItems: 'flex-end' }}
      >
        <label style={{ display: 'flex', flexDirection: 'column', gap: '0.25rem', flex: '1 1 220px' }}>
          <span style={{ fontSize: '0.75rem', color: 'var(--color-muted)' }}>Anchor Domain</span>
          <input
            type="text"
            value={domain}
            onChange={(e) => setDomain(e.target.value)}
            placeholder="testanchor.stellar.org"
            required
            style={{
              padding: '0.5rem 0.65rem',
              borderRadius: 'var(--radius)',
              border: '1px solid var(--color-border)',
              background: 'var(--color-bg)',
              color: 'var(--color-text)',
            }}
          />
        </label>

        <label style={{ display: 'flex', flexDirection: 'column', gap: '0.25rem', flex: '0 1 110px' }}>
          <span style={{ fontSize: '0.75rem', color: 'var(--color-muted)' }}>Asset Code</span>
          <input
            type="text"
            value={assetCode}
            onChange={(e) => setAssetCode(e.target.value)}
            placeholder="USDC"
            required
            style={{
              padding: '0.5rem 0.65rem',
              borderRadius: 'var(--radius)',
              border: '1px solid var(--color-border)',
              background: 'var(--color-bg)',
              color: 'var(--color-text)',
            }}
          />
        </label>

        <label style={{ display: 'flex', flexDirection: 'column', gap: '0.25rem', flex: '0 1 120px' }}>
          <span style={{ fontSize: '0.75rem', color: 'var(--color-muted)' }}>Amount (opt.)</span>
          <input
            type="number"
            min="0"
            step="any"
            value={amount}
            onChange={(e) => setAmount(e.target.value)}
            placeholder="50"
            style={{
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
          {busy ? 'Authenticating…' : 'Start Cash-Out →'}
        </button>
      </form>

      {error && (
        <p style={{ marginTop: '0.75rem', fontSize: '0.8rem', color: 'var(--color-danger)' }}>
          {error}
        </p>
      )}
      {interactiveUrl && (
        <p style={{ marginTop: '0.75rem', fontSize: '0.8rem', color: 'var(--color-muted)' }}>
          Anchor session opened.{' '}
          <a
            href={interactiveUrl}
            target="_blank"
            rel="noopener noreferrer"
            style={{ color: 'var(--color-accent)' }}
          >
            Re-open interactive withdrawal window ↗
          </a>
        </p>
      )}
    </div>
  );
}
