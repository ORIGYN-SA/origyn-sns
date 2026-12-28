// Dev only (NEXT_PUBLIC_SWAPIC_ENV=local, `pnpm dev:local`): the app against the local test DEX that swapic-backend's
// tools/dex-local starts. Its throwaway trader key signs every DEX call and the local replica's root key is fetched, which
// no mainnet agent ever does. Reached only through inline `process.env.NEXT_PUBLIC_SWAPIC_ENV === 'local'` checks, so the
// bundler drops this file from every other build; scripts/check-build.mjs refuses a build that holds LOCAL_MARKER.
import { HttpAgent } from '@icp-sdk/core/agent';
import { Ed25519KeyIdentity } from '@icp-sdk/core/identity';
import type { IcpCaller } from '@/lib/icp';

export const LOCAL_MARKER = 'LOCAL-DEX-SIGNER-MARKER';

interface LocalDex {
  /** The trader's Ed25519 secret key, hex (tools/dex-local/out/local.json). */
  traderKey: string;
  trader: string;
}

function localDex(): LocalDex {
  (globalThis as { __SWAPIC_LOCAL_MARKER__?: string }).__SWAPIC_LOCAL_MARKER__ = LOCAL_MARKER;
  return JSON.parse(process.env.NEXT_PUBLIC_SWAPIC_DEX_LOCAL ?? '{}') as LocalDex;
}

const bytes = (hex: string) => Uint8Array.from((hex.match(/../g) ?? []).map((b) => Number.parseInt(b, 16)));

let reader: Promise<HttpAgent> | null = null;
let signer: Promise<IcpCaller> | null = null;

/** An anonymous agent on the local replica, its root key fetched. */
export function localReader(host: string): Promise<HttpAgent> {
  return (reader ??= HttpAgent.create({ host, shouldFetchRootKey: true }));
}

/** The trader's agent on the local replica: the connected ICP wallet of a local run. */
export function localCaller(host: string): Promise<IcpCaller> {
  return (signer ??= (async () => {
    const local = localDex();
    const identity = Ed25519KeyIdentity.fromSecretKey(bytes(local.traderKey));
    const principal = identity.getPrincipal();
    if (local.trader && principal.toText() !== local.trader) {
      console.warn(`local DEX: the trader key signs as ${principal.toText()}, local.json names ${local.trader}`);
    }
    const agent = await HttpAgent.create({ host, identity, shouldFetchRootKey: true });
    return { agent, principal };
  })());
}

/** The trader's principal, for the wallet store (the local run's connected ICP wallet). */
export function localTrader(): string {
  const local = localDex();
  return local.trader || Ed25519KeyIdentity.fromSecretKey(bytes(local.traderKey)).getPrincipal().toText();
}
