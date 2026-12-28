import { Address, Keypair, nativeToScVal, xdr } from '@stellar/stellar-sdk';
import { parseEvent } from '../parser';
import { computeEntropyScore, computeTrustSignals } from '../metrics';
import { renderBadgeSvg } from '../api';
import type { PaymentRow } from '../types';

const CREATOR = Keypair.random().publicKey();
const SUBSCRIBER = Keypair.random().publicKey();
const CONTRACT = 'CAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAABSC4';

function makeMap(entries: Array<[string, xdr.ScVal]>): xdr.ScVal {
  return xdr.ScVal.scvMap(
    entries.map(
      ([k, v]) =>
        new xdr.ScMapEntry({
          key: xdr.ScVal.scvSymbol(k),
          val: v,
        })
    )
  );
}

describe('parser.parseEvent', () => {
  it('decodes PaymentRecorded with proper StrKey addresses and i128 amount', () => {
    const raw = {
      contractId: CONTRACT,
      ledger: 42,
      txHash: 'txhash1',
      topic: [xdr.ScVal.scvSymbol('PaymentRecorded')],
      value: makeMap([
        ['subscriber', new Address(SUBSCRIBER).toScVal()],
        ['creator', new Address(CREATOR).toScVal()],
        ['amount', nativeToScVal(15_000_000n, { type: 'i128' })],
        ['timestamp', nativeToScVal(1_700_000_000n, { type: 'u64' })],
        ['is_renewal', nativeToScVal(false, { type: 'bool' })],
      ]),
    };

    const parsed = parseEvent(raw);
    expect(parsed).not.toBeNull();
    expect(parsed).toMatchObject({
      contractId: CONTRACT,
      ledgerSequence: 42,
      transactionHash: 'txhash1',
      subscriber: SUBSCRIBER,
      creator: CREATOR,
      amountStroops: 15_000_000n,
      timestamp: 1_700_000_000n,
      isRenewal: false,
    });
  });

  it('decodes ReputationStake StakeDeposited and DisputeResolved events', () => {
    const stakeRaw = {
      contractId: CONTRACT,
      ledger: 100,
      txHash: 'txstake',
      topic: [xdr.ScVal.scvSymbol('StakeDeposited')],
      value: makeMap([
        ['creator', new Address(CREATOR).toScVal()],
        ['amount', nativeToScVal(50_000_000n, { type: 'i128' })],
        ['ledger', nativeToScVal(100, { type: 'u32' })],
      ]),
    };

    const stakeParsed = parseEvent(stakeRaw);
    expect(stakeParsed).toMatchObject({
      kind: 'StakeDeposited',
      creator: CREATOR,
      amountStroops: 50_000_000n,
      ledger: 100,
    });

    const disputeRaw = {
      contractId: CONTRACT,
      ledger: 105,
      txHash: 'txdispute',
      topic: [xdr.ScVal.scvSymbol('DisputeResolved')],
      value: makeMap([
        ['dispute_id', nativeToScVal(7, { type: 'u32' })],
        ['creator', new Address(CREATOR).toScVal()],
        ['slashed', nativeToScVal(true, { type: 'bool' })],
        ['ledger', nativeToScVal(105, { type: 'u32' })],
      ]),
    };

    const disputeParsed = parseEvent(disputeRaw);
    expect(disputeParsed).toMatchObject({
      disputeId: 7,
      creator: CREATOR,
      slashed: true,
      ledger: 105,
    });
  });
});

describe('metrics.computeEntropyScore', () => {
  const row = (sub: string, ts: number, amt: string): PaymentRow => ({
    id: 1,
    subscriber_address: sub,
    creator_address: CREATOR,
    amount_stroops: amt,
    payment_timestamp: String(ts),
    is_renewal: false,
    ledger_sequence: '1',
    transaction_hash: 'tx',
    recorded_at: new Date(),
  });

  it('penalizes single-payer jittered sybil bursts relative to diverse organic payments', () => {
    const sybil = [
      row('GSUB1', 1000, '5000000'),
      row('GSUB1', 1060, '5000000'),
      row('GSUB1', 1120, '5000000'),
      row('GSUB1', 1180, '5000000'),
    ];
    const organic = [
      row('GSUB1', 1000, '5000000'),
      row('GSUB2', 1420, '15000000'),
      row('GSUB3', 9800, '5000000'),
      row('GSUB4', 10200, '25000000'),
    ];

    expect(computeEntropyScore(sybil)).toBeLessThan(0.1);
    expect(computeEntropyScore(organic)).toBeGreaterThan(0.6);

    const sybilSignals = computeTrustSignals(sybil);
    expect(sybilSignals.uniquePayers).toBe(1);
    expect(sybilSignals.topPayerShare).toBe(1);
    expect(sybilSignals.trustTier).toBe('low');

    const organicSignals = computeTrustSignals(organic);
    expect(organicSignals.uniquePayers).toBe(4);
    expect(organicSignals.topPayerShare).toBe(0.5);
    expect(organicSignals.trustTier).toBe('high');
  });

  it('parses DisputeExpired events cleanly', () => {
    const expiredRaw = {
      contractId: CONTRACT,
      ledger: 200,
      txHash: 'txexpired',
      topic: [xdr.ScVal.scvSymbol('DisputeExpired')],
      value: makeMap([
        ['dispute_id', nativeToScVal(3, { type: 'u32' })],
        ['creator', new Address(CREATOR).toScVal()],
        ['disputer', new Address(SUBSCRIBER).toScVal()],
        ['bond_refunded', nativeToScVal(10_000_000n, { type: 'i128' })],
        ['ledger', nativeToScVal(200, { type: 'u32' })],
      ]),
    };

    expect(parseEvent(expiredRaw)).toMatchObject({
      kind: 'DisputeExpired',
      disputeId: 3,
      creator: CREATOR,
      disputer: SUBSCRIBER,
      bondRefundedStroops: 10_000_000n,
      ledger: 200,
    });
  });

  it('renders live SVG verification badges for verified and slashed creators', () => {
    const okSvg = renderBadgeSvg({
      activeSubscribers: 42,
      trustTier: 'high',
      eligibleForEscrow: true,
    });
    expect(okSvg).toContain('42 active');
    expect(okSvg).toContain('HIGH');
    expect(okSvg).toContain('#16a34a');

    const slashedSvg = renderBadgeSvg({
      activeSubscribers: 42,
      trustTier: 'high',
      eligibleForEscrow: false,
    });
    expect(slashedSvg).toContain('SLASHED');
    expect(slashedSvg).toContain('#dc2626');
  });
});
