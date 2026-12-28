// Where every DEX call goes: config.dex names the replica the DEX and its tokens' ledgers answer on. Reads use one
// anonymous agent there. Writes use the connected ICP wallet's agent (useDexCaller), and in a local run the local test
// trader's (local.ts). Mainnet agents never fetch a root key.
import { HttpAgent, type Agent } from '@icp-sdk/core/agent';
import { config, type DexConfig } from '@/config';

/** The DEX's settings; only DEX screens call this, and they render only when the app has a DEX. */
export function dexConfig(): DexConfig {
  if (!config.dex) throw new Error('this build has no DEX (config.dex is null)');
  return config.dex;
}

export { hasDex } from '../flag';

let reader: Promise<Agent> | null = null;

/** The anonymous agent every DEX and ledger read goes through. */
export function dexReader(): Promise<Agent> {
  const dex = dexConfig();
  if (process.env.NEXT_PUBLIC_SWAPIC_ENV === 'local') {
    // eslint-disable-next-line @typescript-eslint/no-require-imports
    return (require('./local') as typeof import('./local')).localReader(dex.host);
  }
  return (reader ??= HttpAgent.create({ host: dex.host }));
}
