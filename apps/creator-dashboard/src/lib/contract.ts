/**
 * contract.ts
 *
 * Soroban contract interaction helpers for the creator dashboard.
 *
 * This module builds, simulates, and submits transactions to the
 * SubscriptionRegistry Soroban contract.
 *
 * Environment variables required:
 *   VITE_SOROBAN_RPC_URL      — e.g. https://soroban-testnet.stellar.org
 *   VITE_CONTRACT_ID          — the deployed SubscriptionRegistry contract ID
 *   VITE_NETWORK_PASSPHRASE   — e.g. "Test SDF Network ; September 2015"
 */

import {
  Contract,
  Networks,
  SorobanRpc,
  Transaction,
  TransactionBuilder,
  BASE_FEE,
  nativeToScVal,
  scValToNative,
  Address,
  xdr,
} from '@stellar/stellar-sdk';
import { StellarWalletsKit } from '@creit.tech/stellar-wallets-kit';

// ---------------------------------------------------------------------------
// Config
// ---------------------------------------------------------------------------

const RPC_URL =
  import.meta.env.VITE_SOROBAN_RPC_URL ?? 'https://soroban-testnet.stellar.org';
const CONTRACT_ID = import.meta.env.VITE_CONTRACT_ID as string;
const ESCROW_CONTRACT_ID = import.meta.env.VITE_ESCROW_CONTRACT_ID as string | undefined;
const NETWORK_PASSPHRASE =
  import.meta.env.VITE_NETWORK_PASSPHRASE ??
  Networks.TESTNET;

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/** A single subscription tier offered by a creator. */
export interface Tier {
  id: number;
  /** Price in stroops (1 USDC = 10_000_000 stroops). */
  price: bigint;
  name: string;
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/** Convert a Tier array to the ScVal representation expected by the contract. */
function tiersToScVal(tiers: Tier[]): xdr.ScVal {
  // The Rust Tier struct expects:
  //   "id"    → u32
  //   "name"  → Symbol
  //   "price" → i128
  const tierVals = tiers.map((tier) => {
    return xdr.ScVal.scvMap([
      new xdr.ScMapEntry({
        key: xdr.ScVal.scvSymbol('id'),
        val: nativeToScVal(tier.id, { type: 'u32' }),
      }),
      new xdr.ScMapEntry({
        key: xdr.ScVal.scvSymbol('name'),
        val: nativeToScVal(
          tier.name.toLowerCase().replace(/[^a-z0-9_]/g, '_').slice(0, 32),
          { type: 'symbol' }
        ),
      }),
      new xdr.ScMapEntry({
        key: xdr.ScVal.scvSymbol('price'),
        val: nativeToScVal(tier.price, { type: 'i128' }),
      }),
    ]);
  });
  return xdr.ScVal.scvVec(tierVals);
}

/** Shared helper to simulate, sign, submit, and poll a Soroban contract call. */
async function invokeAndWait(
  kit: StellarWalletsKit,
  signerAddress: string,
  method: string,
  ...args: xdr.ScVal[]
): Promise<string> {
  if (!CONTRACT_ID) {
    throw new Error(
      'VITE_CONTRACT_ID is not set. Copy .env.example to .env and deploy the contract first.'
    );
  }

  const server = new SorobanRpc.Server(RPC_URL, {
    allowHttp: RPC_URL.startsWith('http://'),
  });
  const contract = new Contract(CONTRACT_ID);
  const account = await server.getAccount(signerAddress);

  const tx = new TransactionBuilder(account, {
    fee: BASE_FEE,
    networkPassphrase: NETWORK_PASSPHRASE,
  })
    .addOperation(contract.call(method, ...args))
    .setTimeout(30)
    .build();

  const simResult = await server.simulateTransaction(tx);
  if (SorobanRpc.Api.isSimulationError(simResult)) {
    throw new Error(`Simulation failed: ${simResult.error}`);
  }

  const preparedTx = SorobanRpc.assembleTransaction(tx, simResult).build();
  const { signedTxXdr } = await kit.signTransaction(preparedTx.toXDR(), {
    networkPassphrase: NETWORK_PASSPHRASE,
  });

  const signedTx = TransactionBuilder.fromXDR(
    signedTxXdr,
    NETWORK_PASSPHRASE
  ) as Transaction;

  const sendResult = await server.sendTransaction(signedTx);
  if (sendResult.status === 'ERROR') {
    throw new Error(
      `Transaction submission failed: ${JSON.stringify(sendResult.errorResult)}`
    );
  }

  const txHash = sendResult.hash;
  for (let attempts = 0; attempts < 20; attempts++) {
    await new Promise((r) => setTimeout(r, 2_000));
    const statusResult = await server.getTransaction(txHash);
    if (statusResult.status === SorobanRpc.Api.GetTransactionStatus.SUCCESS) {
      return txHash;
    }
    if (statusResult.status === SorobanRpc.Api.GetTransactionStatus.FAILED) {
      throw new Error(`Transaction failed on-chain. Hash: ${txHash}`);
    }
  }
  throw new Error(`Transaction not confirmed after 20 attempts. Hash: ${txHash}`);
}

export async function registerCreator(
  kit: StellarWalletsKit,
  address: string,
  tiers: Tier[]
): Promise<string> {
  return invokeAndWait(
    kit,
    address,
    'register_creator',
    new Address(address).toScVal(),
    tiersToScVal(tiers)
  );
}

/** Subscribe a fan to a creator's tier (transfers USDC via SAC on-chain). */
export async function subscribeToCreator(
  kit: StellarWalletsKit,
  subscriberAddress: string,
  creatorAddress: string,
  tierId: number
): Promise<string> {
  return invokeAndWait(
    kit,
    subscriberAddress,
    'subscribe',
    new Address(subscriberAddress).toScVal(),
    new Address(creatorAddress).toScVal(),
    nativeToScVal(tierId, { type: 'u32' })
  );
}

/** Renew an active subscription (enforces renewal cooldown on-chain). */
export async function renewSubscription(
  kit: StellarWalletsKit,
  subscriberAddress: string,
  creatorAddress: string
): Promise<string> {
  return invokeAndWait(
    kit,
    subscriberAddress,
    'renew',
    new Address(subscriberAddress).toScVal(),
    new Address(creatorAddress).toScVal()
  );
}

/** Cancel an active subscription. */
export async function cancelSubscription(
  kit: StellarWalletsKit,
  subscriberAddress: string,
  creatorAddress: string
): Promise<string> {
  return invokeAndWait(
    kit,
    subscriberAddress,
    'cancel',
    new Address(subscriberAddress).toScVal(),
    new Address(creatorAddress).toScVal()
  );
}

/** Read a creator's registered tiers from the SubscriptionRegistry contract. */
export async function getCreatorTiers(creatorAddress: string): Promise<Tier[]> {
  if (!CONTRACT_ID) return [];
  const server = new SorobanRpc.Server(RPC_URL, {
    allowHttp: RPC_URL.startsWith('http://'),
  });
  const contract = new Contract(CONTRACT_ID);
  const dummyAccount = await server.getAccount(creatorAddress);
  const tx = new TransactionBuilder(dummyAccount, {
    fee: BASE_FEE,
    networkPassphrase: NETWORK_PASSPHRASE,
  })
    .addOperation(contract.call('get_tiers', new Address(creatorAddress).toScVal()))
    .setTimeout(30)
    .build();

  const sim = await server.simulateTransaction(tx);
  if (SorobanRpc.Api.isSimulationError(sim) || !sim.result) {
    return [];
  }
  const raw = scValToNative(sim.result.retval) as Array<{
    id: number;
    name: string;
    price: bigint;
  }>;
  if (!Array.isArray(raw)) return [];
  return raw.map((t) => ({
    id: Number(t.id),
    name: String(t.name),
    price: BigInt(t.price),
  }));
}

/**
 * Claim an escrowed SponsorshipEscrow campaign payout once the creator's
 * incremental on-chain growth meets the campaign's milestones.
 */
export async function claimSponsorshipCampaign(
  kit: StellarWalletsKit,
  creatorAddress: string,
  campaignId: number
): Promise<string> {
  if (!ESCROW_CONTRACT_ID) {
    throw new Error('VITE_ESCROW_CONTRACT_ID is not set in environment.');
  }

  const server = new SorobanRpc.Server(RPC_URL, {
    allowHttp: RPC_URL.startsWith('http://'),
  });
  const escrow = new Contract(ESCROW_CONTRACT_ID);
  const account = await server.getAccount(creatorAddress);

  const tx = new TransactionBuilder(account, {
    fee: BASE_FEE,
    networkPassphrase: NETWORK_PASSPHRASE,
  })
    .addOperation(
      escrow.call('claim', nativeToScVal(campaignId, { type: 'u32' }))
    )
    .setTimeout(30)
    .build();

  const simResult = await server.simulateTransaction(tx);
  if (SorobanRpc.Api.isSimulationError(simResult)) {
    throw new Error(`Claim simulation failed: ${simResult.error}`);
  }

  const preparedTx = SorobanRpc.assembleTransaction(tx, simResult).build();
  const { signedTxXdr } = await kit.signTransaction(preparedTx.toXDR(), {
    networkPassphrase: NETWORK_PASSPHRASE,
  });

  const signedTx = new Transaction(signedTxXdr, NETWORK_PASSPHRASE);
  const sent = await server.sendTransaction(signedTx);
  if (sent.status === 'ERROR') {
    throw new Error('Claim transaction rejected by RPC.');
  }
  return sent.hash;
}
