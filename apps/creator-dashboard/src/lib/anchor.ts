/**
 * anchor.ts
 *
 * Lightweight SEP-10 (authentication) + SEP-24 (hosted interactive
 * withdrawal) client for turning creator stablecoin payouts into local
 * currency via any Stellar anchor.
 *
 * Defaults to Stellar's public test anchor (`testanchor.stellar.org`) on
 * testnet so creators can test the end-to-end flow immediately.
 *
 * Env vars (optional):
 *   VITE_ANCHOR_DOMAIN     — default: "testanchor.stellar.org"
 *   VITE_ANCHOR_ASSET_CODE — default: "SRT" (testanchor's test token) or "USDC"
 *   VITE_NETWORK_PASSPHRASE — default: Testnet passphrase
 */

import type { StellarWalletsKit } from '@creit.tech/stellar-wallets-kit';

export const DEFAULT_ANCHOR_DOMAIN =
  import.meta.env.VITE_ANCHOR_DOMAIN ?? 'testanchor.stellar.org';

export const DEFAULT_ANCHOR_ASSET_CODE =
  import.meta.env.VITE_ANCHOR_ASSET_CODE ?? 'SRT';

const NETWORK_PASSPHRASE =
  import.meta.env.VITE_NETWORK_PASSPHRASE ?? 'Test SDF Network ; September 2015';

export interface AnchorEndpoints {
  domain: string;
  webAuthEndpoint: string;
  transferServerSep24: string;
}

/**
 * Parses `WEB_AUTH_ENDPOINT` and `TRANSFER_SERVER_SEP24` from an anchor's
 * `/.well-known/stellar.toml` file.
 */
function parseTomlValue(toml: string, key: string): string | null {
  const regex = new RegExp(`^\\s*${key}\\s*=\\s*"([^"]+)"`, 'm');
  const match = toml.match(regex);
  return match ? match[1].trim() : null;
}

export async function discoverAnchor(
  domain: string = DEFAULT_ANCHOR_DOMAIN
): Promise<AnchorEndpoints> {
  const cleanDomain = domain.replace(/^https?:\/\//, '').replace(/\/+$/, '');
  const tomlUrl = `https://${cleanDomain}/.well-known/stellar.toml`;

  const res = await fetch(tomlUrl);
  if (!res.ok) {
    throw new Error(`Could not fetch stellar.toml from ${cleanDomain} (${res.status})`);
  }
  const toml = await res.text();
  const webAuthEndpoint = parseTomlValue(toml, 'WEB_AUTH_ENDPOINT');
  const transferServerSep24 = parseTomlValue(toml, 'TRANSFER_SERVER_SEP24');

  if (!webAuthEndpoint) {
    throw new Error(`Anchor ${cleanDomain} does not advertise WEB_AUTH_ENDPOINT (SEP-10).`);
  }
  if (!transferServerSep24) {
    throw new Error(
      `Anchor ${cleanDomain} does not advertise TRANSFER_SERVER_SEP24 (SEP-24).`
    );
  }

  return {
    domain: cleanDomain,
    webAuthEndpoint: webAuthEndpoint.replace(/\/+$/, ''),
    transferServerSep24: transferServerSep24.replace(/\/+$/, ''),
  };
}

/**
 * Authenticates the connected wallet via SEP-10 and returns a bearer JWT.
 */
export async function authenticateSep10(
  webAuthEndpoint: string,
  account: string,
  kit: StellarWalletsKit
): Promise<string> {
  const challengeUrl = `${webAuthEndpoint}?account=${encodeURIComponent(account)}`;
  const challengeRes = await fetch(challengeUrl);
  if (!challengeRes.ok) {
    const body = await challengeRes.text();
    throw new Error(`SEP-10 challenge failed (${challengeRes.status}): ${body}`);
  }
  const challengeData = (await challengeRes.json()) as {
    transaction?: string;
    network_passphrase?: string;
  };
  if (!challengeData.transaction) {
    throw new Error('SEP-10 challenge response missing transaction XDR.');
  }

  const passphrase = challengeData.network_passphrase ?? NETWORK_PASSPHRASE;
  const { signedTxXdr } = await kit.signTransaction(challengeData.transaction, {
    networkPassphrase: passphrase,
    address: account,
  });

  const tokenRes = await fetch(webAuthEndpoint, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ transaction: signedTxXdr }),
  });
  if (!tokenRes.ok) {
    const body = await tokenRes.text();
    throw new Error(`SEP-10 token exchange failed (${tokenRes.status}): ${body}`);
  }
  const tokenData = (await tokenRes.json()) as { token?: string };
  if (!tokenData.token) {
    throw new Error('SEP-10 response missing JWT token.');
  }
  return tokenData.token;
}

/**
 * Initiates a SEP-24 interactive withdrawal session and returns the hosted
 * anchor URL to open in a popup/tab.
 */
export async function startSep24Withdraw(opts: {
  domain?: string;
  assetCode?: string;
  account: string;
  kit: StellarWalletsKit;
  amount?: string;
}): Promise<{ url: string; id?: string; domain: string }> {
  const assetCode = (opts.assetCode ?? DEFAULT_ANCHOR_ASSET_CODE).toUpperCase();
  const endpoints = await discoverAnchor(opts.domain ?? DEFAULT_ANCHOR_DOMAIN);
  const jwt = await authenticateSep10(
    endpoints.webAuthEndpoint,
    opts.account,
    opts.kit
  );

  const form = new FormData();
  form.append('asset_code', assetCode);
  form.append('account', opts.account);
  if (opts.amount && Number(opts.amount) > 0) {
    form.append('amount', opts.amount);
  }

  const res = await fetch(
    `${endpoints.transferServerSep24}/transactions/withdraw/interactive`,
    {
      method: 'POST',
      headers: { Authorization: `Bearer ${jwt}` },
      body: form,
    }
  );
  if (!res.ok) {
    const body = await res.text();
    throw new Error(`SEP-24 withdraw init failed (${res.status}): ${body}`);
  }

  const data = (await res.json()) as { url?: string; id?: string };
  if (!data.url) {
    throw new Error('SEP-24 response missing interactive URL.');
  }

  return { url: data.url, id: data.id, domain: endpoints.domain };
}
