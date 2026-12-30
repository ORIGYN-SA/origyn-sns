'use client';
// The whole Pool tab's content (Jeff 2026-12-17: direction C for everything in the DEX but the
// swap, a full working prototype with the live transitions). C's switch, "DEX pools | USDC pool | Your positions" (Jeff
// 2026-12-20: DEX pools first, then the USDC pool; the tab opens on DEX pools), stays on top at all times; under it one panel:
//  - DEX pools and Your positions: C's pages in one live MorphFrame, a stack of pages each part opens (a pool, a new
//    position, a token picker, a position, the DEX balance, Collect all, Done); Back returns to the page below;
//  - USDC pool: the caller's live pool page (`usdc`), drawing its own panels.
// From 768 px wide the tab fits the window, as the live History and Scanner do (Jeff 2026-12-20: a long page scrolled the
// whole page): the switch row counts in the page frame for everything under it (--frame-top grows by it, so the live pool
// page's fit and the pickers' heights leave it room), and a DEX page longer than what is left scrolls inside its panel.
// Phones keep the live page scroll.
// Every change is the live calm fade (the old page fades out, the new one fades in, the panel's size glides): between
// pages, between the parts (an outer MorphFrame with no panel of its own holds USDC pool or the DEX parts), and inside a
// page where one part swaps for another (CardSwap). A click on the Pool tab in the nav goes back to the start.
import * as React from 'react';
import { MorphFrame, NoFrame } from '@/components/motion/parts';
import { SwitchRowContext } from '@/components/design/switch-row';
import { useNavReset } from '@/lib/nav-tab';
import { cn } from '@/lib/cn';
import { useScrollFade } from '@/components/ui/use-scroll-fade';
import { Segmented } from '../../shell';
import { tokenOrStandIn, type DexPool, type TokenSymbol } from '../../data';
import { defaultDraft, type DraftInit } from '../../liquidity/model';
import { useDexSync } from '../../live';
import type { ExploreTab } from '../../c-trade/Pools';
import { useDexProto } from '../store';
import { draftOf, withPair, type DraftState } from './draft';
import type { DoneInfo } from './parts';
import {
  BalanceView, CollectAllView, DoneView, MoveTokenView, NewView, PairTokenView, PoolView, PoolsView, PositionView, PositionsView,
  type MoveState,
} from './views';

export type Part = 'usdc' | 'pools' | 'positions';
export type Route =
  | { v: 'pools' }
  | { v: 'pool'; id: number }
  | { v: 'new' }
  | { v: 'pick'; side: 'base' | 'quote' }
  | { v: 'positions' }
  | { v: 'position'; id: number }
  | { v: 'balance' }
  | { v: 'movePick' }
  | { v: 'collectAll' }
  | { v: 'done'; n: number; info: DoneInfo };

const PARTS: { value: Part; label: string }[] = [
  { value: 'pools', label: 'DEX pools' },
  { value: 'usdc', label: 'USDC pool' },
  { value: 'positions', label: 'Your positions' },
];

const rootOf = (part: Part): Route => (part === 'positions' ? { v: 'positions' } : { v: 'pools' });
const keyOf = (r: Route) =>
  r.v === 'pool' || r.v === 'position' ? `${r.v}-${r.id}` : r.v === 'pick' ? `pick-${r.side}` : r.v === 'done' ? `done-${r.n}` : r.v;

// each page's panel size and layout (the live Pool panel's two widths: the pool page's, and the narrow one of its reviews)
const WIDE = 'md:w-full md:max-w-[1204px]';
const NARROW = 'md:w-full md:max-w-[537px]';
const LAYOUT: Record<Route['v'], { frame: string; view: string }> = {
  pools: { frame: WIDE, view: 'gap-y-4' },
  pool: { frame: WIDE, view: 'gap-y-6' },
  new: { frame: WIDE, view: 'gap-6' },
  pick: { frame: NARROW, view: 'gap-6' },
  positions: { frame: WIDE, view: 'gap-y-6' },
  position: { frame: WIDE, view: 'gap-6' },
  balance: { frame: WIDE, view: 'gap-6' },
  movePick: { frame: NARROW, view: 'gap-6' },
  collectAll: { frame: NARROW, view: 'gap-6' },
  done: { frame: NARROW, view: 'gap-6' },
};
// The outer frame draws no panel (the pages inside draw theirs), and lets their edges show while it glides. It sits right
// under the switch (no auto margin above it): a short page centred in the tab's spare height would hop up the moment the
// next page grows past it. Under it the page frame's top is the tab's (--tab-top: the header's and the switch row's).
const OUTER = 'md:w-full md:max-w-[1204px] md:my-0 md:rounded-none md:bg-transparent md:ring-0 !overflow-visible [--frame-top:var(--tab-top)]';
// The tab takes the window's height under the header (the live Swap page's frame), its switch at the top: a page that
// grows or shrinks never moves the switch (the Shell would center a short column, and move it on every change). The switch
// row is the switch (42 px) and its gap, tighter on short windows like the rest of the frame.
const TAB = cn(
  'flex w-full flex-col items-center gap-y-5 md:min-h-[calc(100dvh-var(--frame-top)-var(--frame-bottom))] md:justify-start md:short:gap-y-4 md:tiny:gap-y-3',
  '[--switch-row:62px] md:short:[--switch-row:58px] md:tiny:[--switch-row:54px] [--tab-top:calc(var(--frame-top)+var(--switch-row))]',
);
/** A DEX page's content in its panel: from 768 px wide at most what the window leaves under the switch, then it scrolls
 *  inside the panel, fading at an edge with more behind it (the live History list and pool page's right column). It holds
 *  the panel's padding (the view has none), so the content scrolls under the panel's edge, and a Back button, placed on the
 *  panel's padding (BoxHeader), scrolls with its page. Each page has its own, so a page opens at its top and the one leaving
 *  keeps its place while it fades out. */
// its parts keep their height (a card that hides its overflow would otherwise shrink to fit and cut its own rows)
const PAGE_SCROLL = 'no-scrollbar relative flex w-full flex-col items-center md:max-h-[calc(100dvh-var(--frame-top)-var(--frame-bottom))] md:overflow-y-auto md:overflow-x-hidden md:p-8 [&>*]:shrink-0';
function PageScroll({ className, children }: { className: string; children: React.ReactNode }) {
  const edge = useScrollFade<HTMLDivElement>();
  return <div ref={edge.ref} data-page-scroll className={cn(PAGE_SCROLL, className, edge.fade)}>{children}</div>;
}

/** The token the DEX balance holds most of, in dollars. */
const largest = (dex: Record<TokenSymbol, number>, held: TokenSymbol[]) =>
  [...held].sort((a, b) => (dex[b] ?? 0) * tokenOrStandIn(b).priceUsd - (dex[a] ?? 0) * tokenOrStandIn(a).priceUsd)[0]!;

/** Where the tab starts (boards): a part, and the pages open in it. */
export interface PoolStart { part: Part; stack?: Route[]; draft?: DraftInit }

export function PoolTabC({ usdc, start, onSwap }: {
  /** The USDC pool part: the live pool page. */
  usdc: React.ReactNode;
  start?: PoolStart;
  /** A pool page's Swap: opens the swap for this pool (no Swap button without it). */
  onSwap?: (pool: DexPool) => void;
}) {
  useDexSync();
  const first = start?.part ?? 'pools';
  const [part, setPart] = React.useState<Part>(first);
  const [stack, setStack] = React.useState<Route[]>(() => start?.stack ?? [rootOf(first)]);
  const [listTab, setListTab] = React.useState<ExploreTab>('pools');
  const [listQ, setListQ] = React.useState('');
  const [draft, setDraft] = React.useState<DraftState>(() => draftOf(start?.draft ?? defaultDraft(useDexProto.getState().pools), useDexProto.getState().pools));
  const [move, setMove] = React.useState<MoveState>({ kind: 'deposit', symbol: 'ICP', text: '' });
  const dones = React.useRef(0);

  const top = stack[stack.length - 1]!;
  const go = (r: Route) => setStack((s) => [...s, r]);
  const back = (n = 1) => setStack((s) => (s.length > n ? s.slice(0, s.length - n) : s.slice(0, 1)));
  const show = (p: Part, pages?: Route[]) => {
    // leaving the USDC pool part: its address goes back to the pool page's, so the part opens there next time
    if (part === 'usdc' && p !== 'usdc' && window.location.pathname !== '/pool') window.history.replaceState(null, '', '/pool');
    setPart(p);
    setStack(pages ?? [rootOf(p)]);
  };
  useNavReset('Pool', () => show(first));

  const openNew = (init: DraftInit) => {
    setDraft(draftOf(init, useDexProto.getState().pools));
    go({ v: 'new' });
  };
  const done = (info: DoneInfo) => go({ v: 'done', n: ++dones.current, info });
  const openBalance = (kind: MoveState['kind']) => {
    const dex = useDexProto.getState().dex;
    setMove((m) => {
      // a withdrawal names a token the DEX balance holds (the largest, unless the one picked is held)
      const held = (Object.keys(dex) as TokenSymbol[]).filter((k) => (dex[k] ?? 0) > 0);
      const symbol = kind === 'withdraw' && !held.includes(m.symbol) && held[0] ? largest(dex, held) : m.symbol;
      return { kind, symbol, text: '' };
    });
    go({ v: 'balance' });
  };
  const pickPair = (side: 'base' | 'quote', s: TokenSymbol) => {
    setDraft((d) => {
      if (s === d[side]) return d;
      const pools = useDexProto.getState().pools;
      const other = side === 'base' ? d.quote : d.base;
      // the other side's token: the two change places
      if (s === other) return withPair(d, d.quote, d.base, pools);
      return withPair(d, side === 'base' ? s : d.base, side === 'quote' ? s : d.quote, pools);
    });
    back();
  };

  const page = (r: Route): React.ReactNode => {
    switch (r.v) {
      case 'pools':
        return (
          <PoolsView
            tab={listTab}
            onTab={setListTab}
            q={listQ}
            onQ={setListQ}
            onPool={(p) => go({ v: 'pool', id: p.id })}
            onToken={(t) => { setListTab('pools'); setListQ(t.symbol); }}
            onNew={() => openNew(defaultDraft(useDexProto.getState().pools))}
          />
        );
      case 'pool':
        return (
          <PoolView
            id={r.id}
            onBack={() => back()}
            onSwap={onSwap ?? null}
            onAdd={(p) => openNew({ base: p.base.symbol as TokenSymbol, quote: p.quote.symbol as TokenSymbol, fee: p.fee, preset: 'wide' })}
            onPosition={(p) => go({ v: 'position', id: p.id })}
          />
        );
      case 'new':
        return <NewView state={draft} set={(f) => setDraft(f)} onBack={() => back()} onPick={(side) => go({ v: 'pick', side })} onOpened={done} />;
      case 'pick':
        return <PairTokenView picked={draft[r.side]} onPick={(s) => pickPair(r.side, s)} onBack={() => back()} />;
      case 'positions':
        return (
          <PositionsView
            onOpen={(p) => go({ v: 'position', id: p.id })}
            onNew={() => openNew(defaultDraft(useDexProto.getState().pools))}
            onCollectAll={() => go({ v: 'collectAll' })}
            onDeposit={() => openBalance('deposit')}
            onWithdraw={() => openBalance('withdraw')}
          />
        );
      case 'position':
        return <PositionView id={r.id} onBack={() => back()} onDone={done} />;
      case 'balance':
        return <BalanceView move={move} setMove={(f) => setMove(f)} onBack={() => back()} onPick={() => go({ v: 'movePick' })} onDone={done} />;
      case 'movePick':
        return <MoveTokenView move={move} onPick={(s) => { setMove((m) => ({ ...m, symbol: s, text: m.symbol === s ? m.text : '' })); back(); }} onBack={() => back()} />;
      case 'collectAll':
        return <CollectAllView onBack={() => back()} onDone={done} />;
      case 'done': {
        const view = r.info.view;
        return (
          <DoneView
            info={r.info}
            onDone={() => back(r.info.back)}
            onView={view === undefined ? undefined : () => show('positions', [{ v: 'positions' }, { v: 'position', id: view }])}
          />
        );
      }
    }
  };

  const layout = LAYOUT[top.v];
  return (
    <div className={TAB} data-switch-row>
      <Segmented id="c-switch" items={PARTS} itemClassName="px-3 md:px-4" value={part} onChange={(p) => show(p)} />
      <MorphFrame calm view={part === 'usdc' ? 'usdc' : 'dex'} frameClass={OUTER} viewClass="md:p-0">
        {(v) =>
          v === 'usdc' ? (
            <SwitchRowContext.Provider value>
              <NoFrame>{usdc}</NoFrame>
            </SwitchRowContext.Provider>
          ) : (
            <MorphFrame calm view={keyOf(top)} frameClass={layout.frame} viewClass="md:p-0">
              {() => <PageScroll className={layout.view}>{page(top)}</PageScroll>}
            </MorphFrame>
          )
        }
      </MorphFrame>
    </div>
  );
}
