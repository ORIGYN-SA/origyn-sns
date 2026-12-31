'use client';
// The Swap tab's panel for an ICP to ICP pair the DEX lists (Jeff 2026-12-17: A's swap, the wallet and the DEX balance
// made cleaner). SwapHome renders it in SwapFlow's place with SwapFlow's props: Swap, Review swap and Your swap change in
// place in one frame (MorphFrame), the token cards open SwapHome's live token page, and the pick goes into the live form
// (useSwapForm), so any other pair goes back to the live swap.
//  Quote: the quoter's /dex/quote, asked 400 ms after typing stops (at once after Max) and again every 10 s the timer
//  counts down; the route on screen stays while a new amount is asked (the button waits, as live).
//  Wallet or DEX balance: the wallet, and nothing else is shown, until the DEX balance holds some of the From token; then
//  the amount card's one choice picks where the swap pays from, and the tokens bought go back to the same place.
//  Review swap: follows the quote until its button is pressed. The button signs the real steps (the approval from a
//  wallet, then the swap, held to the quote's minimum); after the live hold Your swap opens, the route card shrinking
//  into its circle. A refused step says why and the button can try again.
import * as React from 'react';
import { useRouter } from 'next/navigation';
import type { SwapFlow } from '@/features/swap/components/SwapFlow';
import { useSwapForm } from '@/features/swap/form';
import { swapButton } from '@/features/swap/button';
import { MorphFrame } from '@/components/motion/parts';
import { CountdownLabel } from '@/components/ui/countdown-label';
import { COMPACT_VIEW } from '@/components/design/fit';
import type { StepView } from '@/components/orders/types';
import { useQuery } from '@tanstack/react-query';
import { ApiError } from '@/lib/api/http';
import { formatAmount, formatUnits, formatUsd, maxIcp, parseUnits, usdMicro } from '@/lib/money';
import { MS, useFirstRender, useReducedMotion } from '@/lib/motion';
import { useWallets } from '@/lib/wallets';
import { useWalletMenu } from '@/lib/wallets/menu';
import { priceText, type TokenSymbol } from '../../data';
import { eventOf, swapRun } from '../../actions';
import { useDexCaller } from '../../api/caller';
import { failureLine } from '../../api/errors';
import { dexQuote as askQuote } from '../../api/quoter';
import { whole } from '../../api/units';
import { useRefreshDex } from '../../live';
import { ledgerFees, ledgerFeesText, swapSeconds } from '../../trade/fixtures';
import { WarnBox, type RowData } from '../../trade/parts';
import { useDexProto } from '../store';
import { DexDone, type DoneSwap } from './Done';
import { useDexSwapPrefs, useSlippagePrefs } from './prefs';
import { DexReview, dexWalletSteps, priceLine, type ReviewSnap } from './Review';
import { BUSY_RETRY_MS, dexTokenOf, protoRouteOf, retryBusy, routeCards, type Place, type RouteCard } from './route';
import { SwapView } from './SwapView';

export { isDexPair, dexTokenOf } from './route';

export type DexSwapPanelProps = React.ComponentProps<typeof SwapFlow>;

/** A new amount is priced this long after typing stops. */
const QUOTE_DEBOUNCE_MS = 400;
/** The DEX quote's cycle: the timer counts it down and the price is asked again (data/quotes.ts refreshSeconds). */
const QUOTE_CYCLE_MS = 10_000;
const NO_ROUTE = 'No route found for this amount';

const pause = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

/** Why the quoter gave no quote, in one line (its codes, docs/superpowers/specs dex quoter api). */
function quoteFailure(e: unknown): { empty: boolean; text: string } {
  const code = e instanceof ApiError ? e.code : '';
  if (code === 'noRoute') return { empty: true, text: NO_ROUTE };
  if (code === 'notEnoughLiquidity') return { empty: true, text: 'Not enough liquidity for this amount' };
  if (code === 'amountTooSmall') return { empty: true, text: 'This amount is too small to swap' };
  if (code === 'tokenPaused') return { empty: true, text: 'This token is paused on the DEX right now' };
  if (code === 'swapsPaused') return { empty: true, text: 'Swaps are paused on the DEX right now' };
  return { empty: false, text: 'The DEX is not answering right now' };
}

/** A probe this many dollars big prices the pair before an amount is typed. */
const PROBE_USD = 100;

function useDebounced<T>(value: T, ms: number): T {
  const [v, setV] = React.useState(value);
  React.useEffect(() => {
    const t = setTimeout(() => setV(value), ms);
    return () => clearTimeout(t);
  }, [value, ms]);
  return v;
}

/** When the price on screen was asked: now whenever `key` changes (in the same render, so a timer never shows an old
 *  count first), then again every `cycleMs` unless `hold`. */
function useCycle(key: string | null, cycleMs: number, hold = false) {
  const [s, setS] = React.useState(() => ({ key, at: Date.now() }));
  const changed = s.key !== key;
  const now = changed ? Date.now() : s.at;
  if (changed) setS({ key, at: now });
  React.useEffect(() => {
    if (key === null || hold) return;
    const t = setTimeout(() => setS({ key, at: Date.now() }), Math.max(0, s.at + cycleMs - Date.now()));
    return () => clearTimeout(t);
  }, [s, key, cycleMs, hold]);
  return now;
}

export function DexSwapPanel({ view, setView, onPick }: DexSwapPanelProps) {
  const router = useRouter();
  const f = useSwapForm();
  const icp = useWallets((s) => s.icp);
  const openWalletMenu = useWalletMenu((s) => s.openAt);
  const pools = useDexProto((s) => s.pools);
  const walletRaw = useDexProto((s) => s.walletRaw);
  const dexRaw = useDexProto((s) => s.dexRaw);
  const caller = useDexCaller();
  const refresh = useRefreshDex();
  const prefs = useDexSwapPrefs();
  const tin = dexTokenOf(f.from);
  const tout = dexTokenOf(f.to);
  const sym = (tin?.symbol ?? 'ICP') as TokenSymbol;

  // ---------------------------------------------------------------- the quote
  const pairKey = tin && tout ? `${tin.symbol}>${tout.symbol}` : '';
  const typed = f.amountText;
  const want = `${pairKey}|${typed}`;
  const debounced = useDebounced(want, QUOTE_DEBOUNCE_MS);
  // Max asks at once (the live askedAmount)
  const askedKey = f.maxText !== undefined && f.maxText === typed ? want : debounced;

  // ---------------------------------------------------------------- where it pays from
  const hasDex = !!icp && !!tin && (dexRaw[tin.ledger] ?? 0n) > 0n;
  const place: Place = hasDex ? prefs.place : 'wallet';
  const [slipAuto, setSlipAuto] = React.useState(50);
  const slip = useSlippagePrefs(slipAuto);

  // ---------------------------------------------------------------- the quote
  const asked = React.useMemo(() => {
    if (!tin || !tout) return null;
    const cut = askedKey.indexOf('|');
    if (askedKey.slice(0, cut) !== pairKey) return null;
    const text = askedKey.slice(cut + 1);
    try {
      const raw = parseUnits(text, tin.decimals);
      return raw > 0n ? { key: askedKey, text, raw } : null;
    } catch {
      return null;
    }
  }, [askedKey, pairKey, tin, tout]);
  const [frozen, setFrozen] = React.useState(false);
  const quoteQ = useQuery({
    queryKey: ['dex', 'quote', tin?.ledger, tout?.ledger, asked?.raw.toString(), place, slip.auto ? 'auto' : slip.bps],
    queryFn: async ({ signal }) => ({
      key: asked!.key,
      text: asked!.text,
      q: await askQuote(
        { tokenIn: tin!.ledger, tokenOut: tout!.ledger, amount: asked!.raw, side: 'exactIn', from: place, to: place, ...(slip.auto ? {} : { slippageBps: slip.bps }) },
        { signal },
      ),
    }),
    enabled: !!asked && !frozen,
    refetchInterval: frozen ? false : QUOTE_CYCLE_MS,
    retry: retryBusy,
    retryDelay: BUSY_RETRY_MS,
    placeholderData: (prev) => prev,
    // a quote is never taken back from the cache (the app keeps answers a minute): an amount, place or slippage asked
    // again waits for a fresh answer, as the first time
    gcTime: 0,
  });
  const answered = quoteQ.data ?? null;
  const failed = quoteQ.isError && !quoteQ.isFetching ? quoteFailure(quoteQ.error) : null;
  const route = answered && tout ? protoRouteOf(answered.q, pools, place) : null;
  React.useEffect(() => {
    if (answered?.q.slippageAuto) setSlipAuto(answered.q.slippageBps);
  }, [answered?.q.slippageAuto, answered?.q.slippageBps]);
  const quote = asked ? { key: answered?.key ?? '', text: answered?.text ?? '', routes: route ? [route] : [], q: answered?.q ?? null } : null;
  // the pair's price before an amount is typed: a small trade's
  const probe = React.useMemo(() => {
    if (!tin) return null;
    const v = tin.priceUsd > 0 ? PROBE_USD / tin.priceUsd : 1;
    try {
      return parseUnits(v.toFixed(Math.min(tin.decimals, 8)), tin.decimals);
    } catch {
      return null;
    }
  }, [tin]);
  const probeQ = useQuery({
    queryKey: ['dex', 'probe', tin?.ledger, tout?.ledger, probe?.toString()],
    queryFn: ({ signal }) => askQuote({ tokenIn: tin!.ledger, tokenOut: tout!.ledger, amount: probe!, side: 'exactIn', from: 'dex', to: 'dex' }, { signal }),
    enabled: !!tin && !!tout && !!probe && probe > 0n,
    refetchInterval: 30_000,
    retry: retryBusy,
    retryDelay: BUSY_RETRY_MS,
  });
  const spot = probeQ.data && tin && tout ? whole(probeQ.data.amountOut, tout.decimals) / whole(probeQ.data.amountIn, tin.decimals) : null;
  const quotedAt = useCycle(quote?.key ? `${quote.key}|${quoteQ.dataUpdatedAt}` : null, QUOTE_CYCLE_MS);

  // ---------------------------------------------------------------- where it pays from, the amount, the checks
  let amount: bigint | null = null;
  let amountError: string | null = null;
  if (tin && typed) {
    try {
      amount = parseUnits(typed, tin.decimals);
    } catch (e) {
      amountError = (e as Error).message;
    }
  }
  const typedPositive = amount !== null && amount > 0n;
  const held = (p: Place) => (tin ? (p === 'wallet' ? walletRaw[tin.ledger] : dexRaw[tin.ledger]) ?? 0n : 0n);
  const balance = held(place);
  // from the wallet the approve and the transfer each charge the ledger fee
  const feesIn = place === 'wallet' && tin ? 2n * tin.fee : 0n;
  const overBalance = !!icp && typedPositive && amount! + feesIn > balance;

  // ---------------------------------------------------------------- the routes on screen
  const [pickedKey, setPickedKey] = React.useState<string | null>(null);
  const usable = (quote?.routes ?? []).filter((r) => BigInt(r.route.amountOut) > 0n);
  const pickedRoute = usable.find((r) => r.key === pickedKey) ?? usable[0] ?? null;
  const cards = tout ? routeCards(usable, tout) : [];
  const picked = cards.find((c) => c.key === pickedRoute?.key) ?? null;
  // the last answer stays on screen while a new one is asked, but only the answer for this amount, place and slippage
  // can be signed: another place's lands elsewhere and pays other fees, another slippage's carries the other limit
  const settling = !quote || quoteQ.isPlaceholderData || (quote.text !== typed && !failed);
  const listState: 'ready' | 'loading' | 'empty' = !quote ? 'loading' : failed?.empty ? 'empty' : cards.length && !failed ? 'ready' : failed ? 'empty' : 'loading';
  const button = swapButton({
    from: true, to: true, amount, amountError, overBalance,
    quote: settling ? 'loading' : listState === 'ready' ? 'ready' : 'empty',
    hasOptions: cards.length > 0, recipientShown: false, recipientError: null, fromWallet: !!icp, recipient: !!icp,
  });
  // the routes on screen speak until the new amount's come (no line that blinks while typing)
  const message = !typedPositive ? undefined
    : listState === 'empty' ? failed?.text ?? NO_ROUTE
    : overBalance ? `Not enough ${f.from?.symbol ?? sym} in your ${place === 'wallet' ? 'wallet' : 'DEX balance'}` : undefined;
  const usd = tin && tin.priced && amount !== null ? usdMicro(amount, tin.decimals, priceText(tin)) : null;
  // the picked route's price; with no amount typed, a small trade's (at once, not when the cleared amount's quote lands)
  const perOne = typedPositive && pickedRoute ? pickedRoute.out / pickedRoute.amountIn : spot;

  const onMax = () => {
    if (!tin || !icp) return;
    const max = place === 'wallet' ? maxIcp(balance, tin.fee) : balance;
    const text = formatUnits(max, tin.decimals).replace(/,/g, '');
    f.set({ amountText: text, maxText: text });
  };

  // ---------------------------------------------------------------- Review swap and signing
  const [snap, setSnap] = React.useState<ReviewSnap | null>(null);
  const [states, setStates] = React.useState<StepView['state'][] | undefined>(undefined);
  const [busy, setBusy] = React.useState(false);
  const [done, setDone] = React.useState<DoneSwap | null>(null);
  const [error, setError] = React.useState<string | null>(null);
  const [glide, setGlide] = React.useState(false);
  const [run, setRun] = React.useState(0);
  const routeRef = React.useRef<HTMLDivElement>(null);
  const alive = React.useRef(true);
  // (set again on each mount: Strict Mode mounts twice)
  React.useEffect(() => {
    alive.current = true;
    return () => { alive.current = false; };
  }, []);
  const signing = React.useRef(false);
  const reviewAt = useCycle(view === 'review' && snap ? `review-${run}-${quoteQ.dataUpdatedAt}` : null, QUOTE_CYCLE_MS, busy);
  // the review follows each new quote of the same amount until its button is pressed
  React.useEffect(() => {
    if (view !== 'review' || busy || !snap || !answered || !picked || !pickedRoute) return;
    if (answered.q === snap.quote) return;
    setSnap((s) => (s ? { ...s, route: pickedRoute, card: picked, quote: answered.q, bps: answered.q.slippageBps, auto: answered.q.slippageAuto } : s));
  }, [view, busy, snap, answered, picked, pickedRoute]);

  // Phones: a new view starts at the top of the page (as SwapFlow).
  const reduced = useReducedMotion();
  const first = useFirstRender();
  const viewKey = view === 'status' ? `status-${run}` : view;
  React.useEffect(() => {
    if (first || typeof window === 'undefined' || window.scrollY === 0) return;
    window.scrollTo({ top: 0, behavior: reduced ? 'auto' : 'smooth' });
  }, [viewKey]); // eslint-disable-line react-hooks/exhaustive-deps

  // Review swap or Your swap with nothing to show (the panel mounted on them, as after a hot reload): back to Swap
  React.useEffect(() => {
    if ((view === 'review' && !snap) || (view === 'status' && (!snap || !done))) setView('swap');
  }, [view, snap, done, setView]);

  const onButton = () => {
    if (button.text === 'Connect wallet') {
      openWalletMenu('icp');
      return;
    }
    if (!button.enabled || !picked || !pickedRoute || !tin || !tout || !f.from || !f.to || !icp) return;
    setSnap({
      fromUi: f.from, toUi: f.to, tin, tout, amountIn: pickedRoute.amountIn, place, route: pickedRoute, card: picked,
      bps: answered?.q.slippageBps ?? slip.bps, auto: answered?.q.slippageAuto ?? slip.auto, deadline: slip.deadline, principal: icp.principal,
      quote: answered!.q,
    });
    setStates(undefined);
    setError(null);
    setBusy(false);
    setView('review');
  };

  const sign = async () => {
    if (!snap || signing.current) return;
    if (!caller) {
      openWalletMenu('icp');
      return;
    }
    signing.current = true;
    setBusy(true);
    setFrozen(true);
    setError(null);
    const steps = dexWalletSteps(snap);
    const minutes = Number(snap.deadline) > 0 ? Number(snap.deadline) : 20;
    const r = swapRun(caller, { route: snap.quote.swapRoute, from: snap.place, to: snap.place, deadlineMin: minutes });
    const startedAt = Date.now();
    const stepTimes: number[] = [];
    let now: StepView['state'][] = steps.map(() => 'todo');
    const show = (next: StepView['state'][]) => { now = next; if (alive.current) setStates(next); };
    for (let i = 0; i < r.jobs.length; i++) {
      show(now.map((x, j) => (j === i ? 'wait' : x)));
      try {
        await r.jobs[i]!();
      } catch (e) {
        show(now.map((x, j) => (j === i ? 'fail' : x)));
        signing.current = false;
        setFrozen(false);
        // the DEX read again: a lost answer may have gone through
        void refresh(null);
        if (alive.current) {
          setError(failureLine(e));
          setBusy(false);
        }
        return;
      }
      show(now.map((x, j) => (j === i ? 'done' : x)));
      stepTimes.push(Date.now());
    }
    const answer = r.answer() as { amount_out?: bigint } | null;
    const got = answer?.amount_out !== undefined ? whole(answer.amount_out, snap.tout.decimals) : snap.card.landed;
    void refresh(eventOf(r));
    if (!alive.current) return;
    setDone({ startedAt, stepTimes, got });
    // the live hold: the last check draws, then Your swap
    await pause(MS.hold);
    if (!alive.current) return;
    signing.current = false;
    setFrozen(false);
    setGlide(true);
    setRun((x) => x + 1);
    setView('status');
  };

  const back = () => {
    if (signing.current) return;
    setStates(undefined);
    setError(null);
    setView('swap');
  };
  const another = () => {
    setPickedKey(null);
    setStates(undefined);
    setBusy(false);
    setGlide(false);
    f.set({ amountText: '', maxText: undefined });
    setView('swap');
  };

  if (!tin || !tout || !f.from || !f.to) return null;

  const timeText = `${swapSeconds(place, place)} sec`;
  const rows = (c: RouteCard): RowData[] =>
    c.impactWarn
      ? [['Minimum received', c.minText], ['LP fees', c.lpText], ['Ledger fees', ledgerFeesText(ledgerFees(tin, tout, place, place))]]
      : [['Minimum received', c.minText], ['Price impact', c.impactText], ['LP fees', c.lpText]];
  const warn = (c: RouteCard) => (c.impactWarn ? <WarnBox label="High price impact" value={c.impactText} /> : undefined);
  const wide = view !== 'swap' || typedPositive;

  return (
    <MorphFrame view={viewKey} wide={wide} viewClass={COMPACT_VIEW}>
      {(v) =>
        v === 'swap' ? (
          <SwapView
            from={f.from!}
            to={f.to!}
            onPick={onPick}
            onFlip={() => { setPickedKey(null); f.flip(); }}
            amountText={typed}
            onAmountText={(t) => f.set({ amountText: t })}
            usdText={usd === null ? null : formatUsd(usd)}
            balanceText={icp ? formatAmount(held('wallet'), tin.decimals) : undefined}
            choice={hasDex ? { value: place, onChange: (p) => prefs.set({ place: p }), wallet: formatAmount(held('wallet'), tin.decimals), dex: formatAmount(held('dex'), tin.decimals) } : undefined}
            onMax={onMax}
            message={message}
            priceText={perOne ? priceLine(tin, tout, perOne) : null}
            slip={slip}
            column={typedPositive}
            listState={listState}
            cards={cards}
            pickedKey={picked?.key ?? null}
            onPickRoute={setPickedKey}
            timer={listState === 'ready' && picked ? <CountdownLabel startedAt={quotedAt} cycleMs={QUOTE_CYCLE_MS} /> : undefined}
            timeText={timeText}
            rows={rows}
            warn={warn}
            button={button}
            onButton={onButton}
          />
        ) : v === 'review' && snap ? (
          <DexReview
            snap={snap}
            states={states}
            waiting={busy}
            routeRef={routeRef}
            timer={busy ? undefined : <CountdownLabel startedAt={reviewAt} cycleMs={QUOTE_CYCLE_MS} />}
            onBack={back}
            onSign={() => void sign()}
            error={error}
          />
        ) : v.startsWith('status') && snap && done ? (
          <DexDone snap={snap} done={done} routeRef={glide ? routeRef : undefined} onNew={another} onHistory={() => router.push('/history')} />
        ) : null
      }
    </MorphFrame>
  );
}
