'use client';
// Where the DEX joins the app, loaded only by a build that has one (../flag.ts): the Swap tab's panel for a pair of DEX
// tokens, and the Pool tab's switch (DEX pools | USDC pool | Your positions) around the live USDC pool page.
import * as React from 'react';
import { useRouter } from 'next/navigation';
import type { SwapFlow } from '@/features/swap/components/SwapFlow';
import { useSwapForm } from '@/features/swap/form';
import { PoolFlow } from '@/features/pool/components/PoolFlow';
import type { DexPool } from './data';
import { useDexLive, useDexSync } from './live';
import { PoolTabC, type PoolStart } from './proto/pool/PoolTab';
import { DexSwapPanel, isDexPair } from './proto/swap/DexSwapPanel';
import { uiToken } from './trade/parts';

type FlowProps = React.ComponentProps<typeof SwapFlow>;

/** The Swap tab's panel: the DEX swap for two tokens the DEX lists, else the live swap (`fallback`). */
export function DexSwapGate({ fallback, ...p }: FlowProps & { fallback: React.ReactNode }) {
  useDexSync();
  // the token table fills in place: its version makes the pair check run again
  useDexLive((s) => s.version);
  const f = useSwapForm();
  return isDexPair(f) ? <DexSwapPanel {...p} /> : <>{fallback}</>;
}

type PoolPath = 'pool' | 'stake' | 'withdraw';

/** The Pool tab with the DEX: it opens on DEX pools; /pool/stake and /pool/withdraw (the USDC pool's own links) and
 *  ?view=usdc open the USDC pool, ?view=positions Your positions, ?view=new a new position. A pool page's Swap opens the
 *  Swap tab on that pair at once (the form takes the pair, so no empty card shows while a link would load). */
export function DexPoolPage({ start }: { start: PoolPath }) {
  const router = useRouter();
  const [first] = React.useState<PoolStart | undefined>(() => {
    if (start !== 'pool') return { part: 'usdc' };
    const v = typeof window === 'undefined' ? null : new URLSearchParams(window.location.search).get('view');
    if (v === 'new') return { part: 'pools', stack: [{ v: 'pools' }, { v: 'new' }] };
    return v === 'usdc' ? { part: 'usdc' } : v === 'positions' ? { part: 'positions' } : undefined;
  });
  const onSwap = (pool: DexPool) => {
    useSwapForm.getState().set({ from: uiToken(pool.base), to: uiToken(pool.quote), amountText: '', maxText: undefined });
    router.push('/');
  };
  return <PoolTabC usdc={<PoolFlow start={start} />} start={first} onSwap={onSwap} />;
}
