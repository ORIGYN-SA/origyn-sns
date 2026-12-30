'use client';
// The Pool tab's pages: the live USDC pool page, or with the DEX (../flag.ts) the DEX's Pool tab, whose code loads only then.
import * as React from 'react';
import { PoolFlow } from '@/features/pool/components/PoolFlow';
import { hasDex } from './flag';

const DexPoolPage = React.lazy(() => import('./app').then((m) => ({ default: m.DexPoolPage })));

export function PoolPage({ start }: { start: 'pool' | 'stake' | 'withdraw' }) {
  if (!hasDex()) return <PoolFlow start={start} />;
  return (
    <React.Suspense fallback={null}>
      <DexPoolPage start={start} />
    </React.Suspense>
  );
}
