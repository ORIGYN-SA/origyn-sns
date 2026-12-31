/**
 * Every value here ships in the site and is public (spec section 3). Each environment's deploy values (API host, the Swapic
 * canister, the site and its asset canister) live in ONE file, sites.json (`preprod` is test.swapic.xyz on prod's servers
 * and the prod DEX, the release before it goes to swapic.xyz); next.config.mjs hands a build its own
 * environment's entry as NEXT_PUBLIC_SWAPIC_SITE, so a build holds no other environment's hosts or canister. The contracts
 * are never configured here: the app reads every contract address from the canister's get_config (guards/context.ts).
 */
import { CHAIN_IDS } from '@/lib/chains';

export type SwapicEnv = 'test' | 'preprod' | 'prod' | 'e2e' | 'local';

/** Where the Swapic DEX is, in one environment's entry; absent or null: the app shows no DEX (no Pool tab switch, no DEX
 *  swap panel), so prod stays exactly as it is until the DEX is installed and its tokens are approved. */
export interface DexSite {
  canisterId: string;
  /** The replica the DEX and its tokens' ledgers answer on; null: icpHost. Local runs name the local replica. */
  host: string | null;
  /** The quoter that serves /dex; null: apiBase. */
  apiBase: string | null;
}

/** The DEX as the app reads it: every DEX call goes to `host`, every /dex read to `apiBase`. */
export interface DexConfig {
  canisterId: string;
  host: string;
  apiBase: string;
  /** A local replica (dev only): its root key is fetched and the local test identity signs. */
  local: boolean;
}

/** One environment's entry in sites.json. */
export interface Site {
  apiBase: string;
  icpHost: string;
  /** The Swapic canister, the spender of every ICP approval; a placeholder until it is created (check-build refuses it). */
  swapicCanisterId: string;
  sentryDsn: string | null;
  siteOrigin: string;
  derivationOrigin: string | null;
  /** The asset canister serving the site; its raw hosts send the visitor to siteOrigin. */
  assetCanister: string | null;
  /** The custom domain the asset canister answers for (.well-known/ic-domains). */
  domain: string | null;
  dex?: DexSite | null;
}

export interface AppConfig {
  env: SwapicEnv;
  /** Quoter and watcher behind one host, by path (contract 1.1). */
  apiBase: string;
  icpHost: string;
  swapicCanisterId: string;
  /** Public by design (platform-v2 src/lib/configs/wagmi.tsx:15). */
  reownProjectId: string;
  /** Public by design; null keeps Sentry off until Jeff gives the DSN. */
  sentryDsn: string | null;
  /** Where the site lives; AppKit's metadata url. */
  siteOrigin: string;
  /** Internet Identity and NFID derive the principal from this origin; null: the page's own. */
  derivationOrigin: string | null;
  /** Raw canister hosts that send the visitor to siteOrigin (same principal every visit). */
  redirectHosts: readonly string[];
  icpChain: string;
  /** CAIP-2 ids the app knows logos for; the quoter's chain list is filtered to these. */
  chains: readonly string[];
  /** The Swapic DEX; null: the app shows no DEX part. */
  dex: DexConfig | null;
}

export const ICP_CHAIN = 'icp:737ba355e855bd4b61279056603e0550';

const REOWN_PROJECT_ID = 'e39ab02c2f3f42471be468601ac0c63d';

const rawHosts = (id: string) => [`${id}.icp0.io`, `${id}.ic0.app`, `${id}.raw.icp0.io`, `${id}.raw.ic0.app`];

export function envOf(env: string | undefined): SwapicEnv {
  if (env === 'test' || env === 'preprod' || env === 'prod' || env === 'e2e' || env === 'local') return env;
  throw new Error('NEXT_PUBLIC_SWAPIC_ENV must be test, preprod, prod, e2e or local');
}

export function appConfig(env: SwapicEnv, site: Site): AppConfig {
  return {
    env, apiBase: site.apiBase, icpHost: site.icpHost, swapicCanisterId: site.swapicCanisterId, reownProjectId: REOWN_PROJECT_ID,
    sentryDsn: site.sentryDsn, siteOrigin: site.siteOrigin, derivationOrigin: site.derivationOrigin,
    redirectHosts: site.assetCanister ? rawHosts(site.assetCanister) : [], icpChain: ICP_CHAIN, chains: CHAIN_IDS,
    dex: site.dex ? {
      canisterId: site.dex.canisterId, host: site.dex.host ?? site.icpHost, apiBase: site.dex.apiBase ?? site.apiBase, local: env === 'local',
    } : null,
  };
}

function buildSite(): Site {
  const raw = process.env.NEXT_PUBLIC_SWAPIC_SITE;
  if (!raw) throw new Error('NEXT_PUBLIC_SWAPIC_SITE is unset: build through next.config.mjs (the npm scripts)');
  return JSON.parse(raw) as Site;
}

export const config: AppConfig = appConfig(envOf(process.env.NEXT_PUBLIC_SWAPIC_ENV), buildSite());

/**
 * True only in the e2e build. For reading only: a site that picks a fake (client, signer) writes
 * `process.env.NEXT_PUBLIC_SWAPIC_ENV === 'e2e'` inline, because the bundler folds that literal to false in
 * the other builds and drops the branch with its require(), while an imported const is not folded.
 */
export const IS_E2E = process.env.NEXT_PUBLIC_SWAPIC_ENV === 'e2e';
