import { readFileSync } from 'node:fs';

// The environment picks its entry of src/config/sites.json (every value in it is public); the build gets that entry alone,
// so it holds no other environment's hosts or canister (src/config/index.ts).
const env = process.env.NEXT_PUBLIC_SWAPIC_ENV;
if (!['test', 'preprod', 'prod', 'e2e', 'local'].includes(env ?? '')) {
  throw new Error('Set NEXT_PUBLIC_SWAPIC_ENV to test, preprod, prod, e2e or local (use the npm scripts)');
}
const site = JSON.parse(readFileSync(new URL('./src/config/sites.json', import.meta.url), 'utf8'))[env];

// `local` (pnpm dev:local, never built for a site): the app against the local test DEX that swapic-backend's
// tools/dex-local starts. SWAPIC_DEX_LOCAL names its out/local.json (the replica, the DEX, the ledgers and the throwaway
// trader key) and SWAPIC_DEX_API the local quoter's URL. Only this branch hands the trader key to the bundle.
const localEnv = {};
if (env === 'local') {
  const file = process.env.SWAPIC_DEX_LOCAL;
  const api = process.env.SWAPIC_DEX_API;
  if (!file || !api) throw new Error('local: set SWAPIC_DEX_LOCAL (tools/dex-local/out/local.json) and SWAPIC_DEX_API (the local quoter URL)');
  const local = JSON.parse(readFileSync(file, 'utf8'));
  site.apiBase = api;
  site.dex = { canisterId: local.dex, host: local.host, apiBase: api };
  const trader = local.identities?.trader;
  if (!trader?.ed25519SecretKeyHex) throw new Error(`local: ${file} names no trader key (identities.trader.ed25519SecretKeyHex)`);
  localEnv.NEXT_PUBLIC_SWAPIC_DEX_LOCAL = JSON.stringify({ traderKey: trader.ed25519SecretKeyHex, trader: trader.principal });
}

// Optional peers of @coinbase/cdp-sdk (reached through @wagmi/connectors' Base Account connector) that the app
// never uses and never installs: one throwing stub stands in (tools/stubs/x402.mjs).
const X402_STUB = './tools/stubs/x402.mjs';

/** @type {import('next').NextConfig} */
const nextConfig = {
  output: 'export',
  env: { NEXT_PUBLIC_SWAPIC_SITE: JSON.stringify(site), ...localEnv },
  images: { unoptimized: true },
  reactStrictMode: true,
  // next dev would otherwise write an AGENTS.md into the repo; docs never enter git
  agentRules: false,
  turbopack: {
    resolveAlias: {
      '@x402/core/client': X402_STUB,
      '@x402/evm': X402_STUB,
      '@x402/evm/exact/client': X402_STUB,
      '@x402/evm/upto/client': X402_STUB,
      '@x402/svm/exact/client': X402_STUB,
    },
  },
};

export default nextConfig;
