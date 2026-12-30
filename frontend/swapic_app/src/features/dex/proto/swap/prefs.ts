'use client';
// DEX prototype, swap part: what the person chose on the DEX swap and keeps while the Swap tab changes pages (the token page
// unmounts the panel): where the swap pays from and pays back to (the wallet unless they pick the DEX balance), and the
// slippage settings (Auto, a preset or typed, and the deadline). The Slippage object is direction A's (trade/parts.tsx), so
// its presets and fields work as they are.
import { create } from 'zustand';
import type { SlipPick, Slippage } from '../../trade/parts';
import type { Place } from '../store';

interface Prefs {
  place: Place;
  pick: SlipPick;
  custom: string;
  deadline: string;
  set(p: Partial<Omit<Prefs, 'set'>>): void;
}

export const useDexSwapPrefs = create<Prefs>()((set) => ({
  place: 'wallet',
  pick: 'auto',
  custom: '',
  deadline: '20',
  set: (p) => set(p),
}));

/** The slippage in force: Auto (`autoBps`, from the quote), a preset, or the typed one (Auto while the field is empty). */
export function useSlippagePrefs(autoBps: number): Slippage {
  const { pick, custom, deadline, set } = useDexSwapPrefs();
  const typed = Math.round(parseFloat(custom) * 100);
  // the quoter takes 1 to 5000 bps here (0 would be Auto's place)
  const typedOk = Number.isFinite(typed) && typed > 0 && typed <= 5000;
  const bps = pick === 'auto' ? autoBps : pick === 'custom' ? (typedOk ? typed : autoBps) : Number(pick);
  return { pick, custom, deadline, bps, auto: pick === 'auto' || (pick === 'custom' && !typedOk), set };
}

/** The deadline in minutes as the review says it (an emptied field keeps the 20 min it started with). */
export const deadlineText = (d: string) => `${Number(d) > 0 ? Number(d) : 20} min`;
