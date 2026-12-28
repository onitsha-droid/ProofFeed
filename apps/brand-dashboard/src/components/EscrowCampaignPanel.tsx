/**
 * EscrowCampaignPanel.tsx
 *
 * Brand-facing SponsorshipEscrow panel embedded in ReportPage.
 * Allows brands to:
 *   1. Inspect an existing campaign's live on-chain status via Soroban RPC.
 *   2. Configure a milestone-based sponsorship campaign targeting incremental
 *      net-new growth above the creator's current baseline (with optional
 *      ReputationStake slash guard), generating a ready-to-run CLI command.
 */

import React, { useState } from 'react';
import {
  Contract,
  Networks,
  SorobanRpc,
  TransactionBuilder,
  BASE_FEE,
  nativeToScVal,
  scValToNative,
} from '@stellar/stellar-sdk';

const RPC_URL =
  import.meta.env.VITE_SOROBAN_RPC_URL ?? 'https://soroban-testnet.stellar.org';
const ESCROW_CONTRACT_ID =
  (import.meta.env.VITE_ESCROW_CONTRACT_ID as string | undefined) ?? '';
const REGISTRY_CONTRACT_ID =
  (import.meta.env.VITE_CONTRACT_ID as string | undefined) ?? '';
const REPUTATION_CONTRACT_ID =
  (import.meta.env.VITE_REPUTATION_CONTRACT_ID as string | undefined) ?? '';
const TOKEN_CONTRACT_ID =
  (import.meta.env.VITE_TOKEN_CONTRACT_ID as string | undefined) ?? '';
const NETWORK_PASSPHRASE =
  import.meta.env.VITE_NETWORK_PASSPHRASE ?? Networks.TESTNET;

interface CampaignInfo {
  id: number;
  status: string;
  amount: string;
  targetActiveSubscribers: number;
  targetLifetimeRevenue: string;
  baselineActiveSubscribers: number;
  baselineLifetimeRevenue: string;
  deadlineLedger: number;
}

function fmtUsdc(stroops: string | bigint): string {
  const n = BigInt(stroops);
  const whole = n / 10_000_000n;
  const cents = (n % 10_000_000n).toString().padStart(7, '0').slice(0, 2);
  return `${whole.toLocaleString('en-US')}.${cents} USDC`;
}

export function EscrowCampaignPanel({
  creatorAddress,
}: {
  creatorAddress: string;
}): React.ReactElement {
  const [payoutUsdc, setPayoutUsdc] = useState('100');
  const [targetSubs, setTargetSubs] = useState('5');
  const [targetRevUsdc, setTargetRevUsdc] = useState('50');
  const [deadlineLedgers, setDeadlineLedgers] = useState('120960');
  const [copied, setCopied] = useState(false);

  const [lookupId, setLookupId] = useState('0');
  const [looking, setLooking] = useState(false);
  const [lookupError, setLookupError] = useState<string | null>(null);
  const [campaign, setCampaign] = useState<CampaignInfo | null>(null);

  const amountStroops = Math.round(Number(payoutUsdc || '0') * 1e7);
  const revStroops = Math.round(Number(targetRevUsdc || '0') * 1e7);
  const repArg = REPUTATION_CONTRACT_ID
    ? `'{"some":"${REPUTATION_CONTRACT_ID}"}'`
    : `'null'`;

  const cliCommand = [
    'stellar contract invoke',
    `  --id ${ESCROW_CONTRACT_ID || '<ESCROW_CONTRACT_ID>'}`,
    '  --source <YOUR_BRAND_KEY>',
    '  --network testnet',
    '  -- create_campaign',
    '  --brand <YOUR_BRAND_ADDRESS>',
    `  --creator ${creatorAddress}`,
    `  --token ${TOKEN_CONTRACT_ID || '<TOKEN_CONTRACT_ID>'}`,
    `  --amount ${amountStroops}`,
    `  --target_active_subscribers ${targetSubs || '0'}`,
    `  --target_lifetime_revenue ${revStroops}`,
    `  --deadline_ledger <CURRENT_LEDGER_PLUS_${deadlineLedgers || '120960'}>`,
    `  --registry ${REGISTRY_CONTRACT_ID || '<REGISTRY_CONTRACT_ID>'}`,
    `  --reputation_stake ${repArg}`,
  ].join(' \\\n');

  function copyCommand() {
    navigator.clipboard
      .writeText(cliCommand)
      .then(() => {
        setCopied(true);
        setTimeout(() => setCopied(false), 2000);
      })
      .catch(() => undefined);
  }

  async function inspectCampaign(e: React.FormEvent) {
    e.preventDefault();
    if (!ESCROW_CONTRACT_ID) {
      setLookupError('VITE_ESCROW_CONTRACT_ID is not configured.');
      return;
    }
    setLooking(true);
    setLookupError(null);
    setCampaign(null);
    try {
      const server = new SorobanRpc.Server(RPC_URL, {
        allowHttp: RPC_URL.startsWith('http://'),
      });
      const account = await server.getAccount(creatorAddress);
      const contract = new Contract(ESCROW_CONTRACT_ID);
      const tx = new TransactionBuilder(account, {
        fee: BASE_FEE,
        networkPassphrase: NETWORK_PASSPHRASE,
      })
        .addOperation(
          contract.call('get_campaign', nativeToScVal(Number(lookupId), { type: 'u32' }))
        )
        .setTimeout(30)
        .build();

      const sim = await server.simulateTransaction(tx);
      if (SorobanRpc.Api.isSimulationError(sim) || !sim.result?.retval) {
        throw new Error(
          SorobanRpc.Api.isSimulationError(sim)
            ? sim.error
            : 'Campaign not found.'
        );
      }

      const raw = scValToNative(sim.result.retval) as Record<string, unknown> | null;
      if (!raw) {
        setLookupError(`Campaign #${lookupId} does not exist.`);
        return;
      }
      setCampaign({
        id: Number(raw.id),
        status: String(raw.status),
        amount: String(raw.amount),
        targetActiveSubscribers: Number(raw.target_active_subscribers),
        targetLifetimeRevenue: String(raw.target_lifetime_revenue),
        baselineActiveSubscribers: Number(raw.baseline_active_subscribers ?? 0),
        baselineLifetimeRevenue: String(raw.baseline_lifetime_revenue ?? '0'),
        deadlineLedger: Number(raw.deadline_ledger),
      });
    } catch (err) {
      setLookupError(err instanceof Error ? err.message : String(err));
    } finally {
      setLooking(false);
    }
  }

  const inputStyle: React.CSSProperties = {
    padding: '8px 10px',
    borderRadius: 'var(--radius)',
    border: '1px solid var(--color-border)',
    background: 'var(--color-bg)',
    color: 'var(--color-text)',
    fontSize: '0.85rem',
  };

  return (
    <section
      style={{
        background: 'var(--color-surface)',
        border: '1px solid var(--color-border)',
        borderRadius: 'var(--radius)',
        padding: '24px',
        marginBottom: 24,
      }}
    >
      <h2
        style={{
          fontSize: '0.85rem',
          fontWeight: 600,
          textTransform: 'uppercase',
          letterSpacing: '0.08em',
          color: 'var(--color-text-muted)',
          marginBottom: 12,
        }}
      >
        Sponsor This Creator (SponsorshipEscrow)
      </h2>
      <p style={{ color: 'var(--color-text-muted)', fontSize: '0.85rem', marginBottom: 16 }}>
        Lock USDC in escrow that releases automatically only after this creator delivers{' '}
        <strong>net-new</strong> on-chain growth above their current baseline (and has not
        been slashed in <code>ReputationStake</code>).
      </p>

      <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fit, minmax(150px, 1fr))', gap: 12, marginBottom: 12 }}>
        <label style={{ display: 'flex', flexDirection: 'column', gap: 4 }}>
          <span style={{ fontSize: '0.72rem', color: 'var(--color-text-muted)' }}>Payout (USDC)</span>
          <input style={inputStyle} type="number" min="1" value={payoutUsdc} onChange={(e) => setPayoutUsdc(e.target.value)} />
        </label>
        <label style={{ display: 'flex', flexDirection: 'column', gap: 4 }}>
          <span style={{ fontSize: '0.72rem', color: 'var(--color-text-muted)' }}>+New Active Subs</span>
          <input style={inputStyle} type="number" min="0" value={targetSubs} onChange={(e) => setTargetSubs(e.target.value)} />
        </label>
        <label style={{ display: 'flex', flexDirection: 'column', gap: 4 }}>
          <span style={{ fontSize: '0.72rem', color: 'var(--color-text-muted)' }}>+New Revenue (USDC)</span>
          <input style={inputStyle} type="number" min="0" value={targetRevUsdc} onChange={(e) => setTargetRevUsdc(e.target.value)} />
        </label>
        <label style={{ display: 'flex', flexDirection: 'column', gap: 4 }}>
          <span style={{ fontSize: '0.72rem', color: 'var(--color-text-muted)' }}>Window (ledgers)</span>
          <input style={inputStyle} type="number" min="1" value={deadlineLedgers} onChange={(e) => setDeadlineLedgers(e.target.value)} />
        </label>
      </div>

      <pre
        style={{
          fontSize: '0.72rem',
          overflowX: 'auto',
          background: 'var(--color-bg)',
          border: '1px solid var(--color-border)',
          borderRadius: 'var(--radius)',
          padding: '10px 12px',
          color: 'var(--color-text)',
          marginBottom: 10,
        }}
      >
        {cliCommand}
      </pre>
      <button
        type="button"
        onClick={copyCommand}
        style={{
          padding: '6px 14px',
          borderRadius: 'var(--radius)',
          border: '1px solid var(--color-border)',
          background: copied ? 'rgba(63, 185, 80, 0.15)' : 'var(--color-bg)',
          color: 'var(--color-text)',
          fontSize: '0.8rem',
          cursor: 'pointer',
          marginBottom: 20,
        }}
      >
        {copied ? '✓ Command Copied' : 'Copy Escrow Invoke Command'}
      </button>

      <form
        onSubmit={(e) => void inspectCampaign(e)}
        style={{ display: 'flex', gap: 8, alignItems: 'center', flexWrap: 'wrap', borderTop: '1px solid var(--color-border)', paddingTop: 16 }}
      >
        <span style={{ fontSize: '0.8rem', color: 'var(--color-text-muted)' }}>Inspect Campaign #</span>
        <input
          style={{ ...inputStyle, width: 80 }}
          type="number"
          min="0"
          value={lookupId}
          onChange={(e) => setLookupId(e.target.value)}
        />
        <button
          type="submit"
          disabled={looking}
          style={{
            padding: '7px 14px',
            borderRadius: 'var(--radius)',
            border: 'none',
            background: 'var(--color-accent)',
            color: '#fff',
            fontSize: '0.8rem',
            cursor: looking ? 'wait' : 'pointer',
          }}
        >
          {looking ? 'Checking…' : 'Load On-Chain Status'}
        </button>
      </form>

      {lookupError && (
        <p style={{ marginTop: 8, fontSize: '0.8rem', color: 'var(--color-danger)' }}>
          {lookupError}
        </p>
      )}
      {campaign && (
        <div style={{ marginTop: 12, fontSize: '0.82rem', color: 'var(--color-text)', lineHeight: 1.6 }}>
          <strong>Campaign #{campaign.id}</strong> — Status: <strong>{campaign.status}</strong> ·
          Escrowed: <strong>{fmtUsdc(campaign.amount)}</strong> ·
          Delta target: <strong>+{campaign.targetActiveSubscribers} subs</strong> &amp;{' '}
          <strong>+{fmtUsdc(campaign.targetLifetimeRevenue)}</strong> ·
          Baseline: {campaign.baselineActiveSubscribers} subs / {fmtUsdc(campaign.baselineLifetimeRevenue)} ·
          Deadline ledger: {campaign.deadlineLedger}
        </div>
      )}
    </section>
  );
}
