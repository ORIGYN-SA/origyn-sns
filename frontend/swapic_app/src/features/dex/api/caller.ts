'use client';
// The agent that signs DEX actions: the connected ICP wallet's (OISY asks the user for every call, ICRC-49), or in a
// local run the local test trader's.
import * as React from 'react';
import type { IcpCaller } from '@/lib/icp';
import { useIcpCaller } from '@/lib/wallets/icp-caller';
import { dexConfig } from './agents';

export function useDexCaller(): IcpCaller | null {
  const wallet = useIcpCaller();
  const [local, setLocal] = React.useState<IcpCaller | null>(null);
  React.useEffect(() => {
    if (process.env.NEXT_PUBLIC_SWAPIC_ENV !== 'local') return;
    let live = true;
    // eslint-disable-next-line @typescript-eslint/no-require-imports
    void (require('./local') as typeof import('./local')).localCaller(dexConfig().host).then((c) => {
      if (live) setLocal(c);
    });
    return () => {
      live = false;
    };
  }, []);
  return process.env.NEXT_PUBLIC_SWAPIC_ENV === 'local' ? local : wallet;
}
