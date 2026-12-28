'use client';
// Each page of the Pool tab's DEX parts, built from C's screens (../../c-trade, ../../c-earn) over the live store
// (../../live.ts). A page reads the store through useStill, so while it fades out it keeps what it showed. Buttons that ask
// the wallet run its real steps in place (./motion useDexButton: an approval per token a wallet pays, then the DEX call),
// then the Done page shows and the DEX is read again.
import * as React from 'react';
import BoxHeader from '@/components/ui/box-header';
import { ConfirmButton } from '@/components/motion/parts';
import { cn } from '@/lib/cn';
import { Segmented } from '../../shell';
import {
  feeLabel, feesUsd, hasFees, inRange, positionUsd, tokenList, tokenOrStandIn,
  type DexPool, type DexPosition, type DexToken, type TokenSymbol,
} from '../../data';
import { useDexActivity, usePoolDetail } from '../../live';
import { PoolsBody, type ExploreTab } from '../../c-trade/Pools';
import { PoolBody } from '../../c-trade/Pool';
import { PairCard, RangeCard as DraftRangeCard, SummaryCard, TierCard, stepsOf } from '../../c-earn/NewPosition';
import { CollectBody, FeesCard, Header, PositionTiles, RangeCard, RemoveBody, TABS, TokensCard, type PositionTab } from '../../c-earn/Position';
import { BalanceCard, PositionsCard } from '../../c-earn/Positions';
import { KINDS, TotalCard, type MoveKind } from '../../c-earn/Balance';
import { AmountBox, BACK, CARD, COLUMNS as NEW_COLUMNS, DetailRow, HAIRLINE, MoneyLine, QUIET_SM, Tiles, usd, usdFor, type WalletStep } from '../../c-earn/parts';
import { amountText, amt, collectView, earnedUsd, keptNote, pairName, removeView, worthText } from '../../positions/fixtures';
import { typed } from '../../positions/parts';
import { ledgerFee } from '../../liquidity/model';
import { dexHoldings, useDexProto } from '../store';
import { deriveDraft, poolIn, type DraftState } from './draft';
import { CardSwap, Reveal, useDexButton, useStill } from './motion';
import { addLegs, addToRun, collectFromRun, deliveredLegs, depositRunFor, moveMaxRaw, newPositionRun, paidIn, removeFromRun, withdrawRunFor } from './calls';
import { formatUnits, parseUnits } from '@/lib/money';
import { whole } from '../../api/units';
import { chain } from '../../actions';
import { AddBody, AmountsCard, DonePage, NO_GAS, PlacePick, RecentCard, StepsLive, TokenPage, addView, approveFor, type AddText, type DoneInfo, type Place } from './parts';

// C's columns, class for class: the new position page's (both columns stay on phones) and the position and balance
// pages' (phones drop the columns and read the cards as one list, in their order classes)
const NEW_LEFT = 'flex w-full min-w-0 flex-col gap-y-4 lg:flex-1';
const NEW_RIGHT = 'flex w-full min-w-0 flex-col gap-y-4 lg:w-[440px] lg:shrink-0';
const COLUMNS = 'flex w-full flex-col gap-4 lg:flex-row lg:items-stretch lg:gap-x-12';
const LEFT = 'flex w-full min-w-0 flex-col gap-y-4 max-lg:contents lg:flex-1';
const RIGHT = 'flex w-full min-w-0 flex-col gap-y-4 max-lg:contents lg:w-[440px] lg:shrink-0';
const POSITION_RIGHT = cn(RIGHT, 'xl:w-[520px]');
/** While the wallet signs, the page takes no clicks (the blue button shows the wallet's state). */
const LOCK = 'pointer-events-none';

const sym = (t: DexToken) => t.symbol as TokenSymbol;
const FEE_SPACING: Record<number, number> = { 100: 1, 500: 10, 3000: 60, 10000: 200 };

/** The store, as this page last showed it while it shows (a page fading out keeps it). */
function useWorld() {
  const wallet = useStill(useDexProto((s) => s.wallet));
  const dex = useStill(useDexProto((s) => s.dex));
  const pools = useStill(useDexProto((s) => s.pools));
  const positions = useStill(useDexProto((s) => s.positions));
  const moves = useStill(useDexProto((s) => s.moves));
  const closed = useStill(useDexProto((s) => s.closed));
  const stats = useStill(useDexProto((s) => s.stats));
  const tokenStats = useStill(useDexProto((s) => s.tokenStats));
  return { wallet, dex, pools, positions, moves, closed, stats, tokenStats };
}
type World = ReturnType<typeof useWorld>;
const balanceIn = (w: Pick<World, 'wallet' | 'dex'>) => (t: DexToken, p: Place) => (p === 'dex' ? w.dex : w.wallet)[sym(t)] ?? 0;

// ---------------------------------------------------------------- DEX pools

export function PoolsView({ tab, onTab, q, onQ, onPool, onToken, onNew }: {
  tab: ExploreTab;
  onTab: (t: ExploreTab) => void;
  q: string;
  onQ: (q: string) => void;
  onPool: (p: DexPool) => void;
  onToken: (t: DexToken) => void;
  onNew: () => void;
}) {
  const { pools, stats, tokenStats } = useWorld();
  const recent = useDexActivity();
  const status = useDexProto((s) => (s.ready ? 'ready' : s.failed ? 'failed' : 'loading'));
  return (
    <PoolsBody
      tab={tab}
      onTab={onTab}
      q={q}
      onQ={onQ}
      stats={stats}
      pools={pools}
      tokens={tokenStats}
      recent={recent}
      status={status}
      onPool={onPool}
      onToken={onToken}
      onNew={onNew}
      frame={(t, list) => <CardSwap id={t}>{list}</CardSwap>}
    />
  );
}

export function PoolView({ id, onBack, onSwap, onAdd, onPosition }: {
  id: number;
  onBack: () => void;
  onSwap: ((p: DexPool) => void) | null;
  onAdd: (p: DexPool) => void;
  onPosition: (p: DexPosition) => void;
}) {
  const { pools, positions } = useWorld();
  const detail = usePoolDetail(pools.find((p) => p.id === id));
  const pool = detail.pool;
  if (!pool) return null;
  return (
    <PoolBody
      pool={pool}
      mine={positions.filter((p) => p.pool.id === id)}
      activity={detail.recent.slice(0, 6)}
      still
      onBack={onBack}
      onSwap={onSwap ? () => onSwap(pool) : null}
      onAdd={() => onAdd(pool)}
      onPosition={onPosition}
    />
  );
}

// ---------------------------------------------------------------- new position

export function NewView({ state, set, onBack, onPick, onOpened }: {
  state: DraftState;
  set: (f: (s: DraftState) => DraftState) => void;
  onBack: () => void;
  onPick: (side: 'base' | 'quote') => void;
  onOpened: (info: DoneInfo) => void;
}) {
  const world = useWorld();
  // the chosen pool's liquidity bands (the range chart's bars) come with its page's details, not with the pools list
  const chosen = poolIn(world.pools, state.base, state.quote, state.fee);
  const detail = usePoolDetail(chosen);
  const full = detail.pool;
  const w = chosen && full ? { ...world, pools: world.pools.map((p) => (p.id === chosen.id ? full : p)) } : world;
  const d = deriveDraft(state, set, w);
  // until the pools have loaded no pool can be called new: the button waits rather than offer to create one that exists
  const poolsReady = useDexProto((s) => s.ready);
  const poolsFailed = useDexProto((s) => s.failed);
  const btn = useDexButton();
  const sign = btn.sign;
  const steps: WalletStep[] = stepsOf(d);
  const label = sign.busy && !sign.waiting ? undefined : !btn.connected ? 'Connect wallet' : d.baseAmount > 0 || d.quoteAmount > 0 ? (d.pool ? 'Open position' : 'Create pool and open position') : 'Set token amount to continue';
  const spacing = FEE_SPACING[d.fee] ?? 60;
  const open = () => btn.go(
    (c) => newPositionRun(c, {
      base: d.base, quote: d.quote, fee: d.fee, tickSpacing: d.pool?.tickSpacing ?? spacing, pool: d.pool, price: d.price!,
      lower: d.lower, upper: d.upper, baseAmount: d.baseAmount, quoteAmount: d.quoteAmount, from: d.payFrom,
    }),
    (r) => {
      const id = Number(r.answer()?.position_id ?? 0n);
      const [paidBase, paidQuote] = paidIn(r, d.base, d.quote, [d.baseAmount, d.quoteAmount]);
      const legs = addLegs(r, [{ t: d.base, asked: d.baseAmount, paid: paidBase }, { t: d.quote, asked: d.quoteAmount, paid: paidQuote }], d.payFrom);
      onOpened({
        title: d.pool ? 'Position opened' : 'Pool created',
        pool: d.pool ?? undefined,
        pair: [d.base, d.quote],
        big: worthText([{ token: d.base, amount: paidBase }, { token: d.quote, amount: paidQuote }]),
        small: `${d.base.symbol} / ${d.quote.symbol} · ${feeLabel(d.fee)} · Position #${id}`,
        legs,
        back: 2,
        view: id,
      });
    },
  );
  return (
    <>
      <div className={cn('w-full', BACK, sign.busy && LOCK)}><BoxHeader title="New position" onBack={onBack} /></div>
      <div className={NEW_COLUMNS}>
        <div data-testid="col-left" className={cn(NEW_LEFT, sign.busy && LOCK)}>
          <PairCard d={d} onPick={onPick} unknown={!poolsReady} />
          <TierCard d={d} unknown={!poolsReady} />
          <DraftRangeCard d={d} className="lg:flex-1" />
        </div>
        <div data-testid="col-right" className={NEW_RIGHT}>
          <div className={cn('contents', sign.busy && '[&>*]:pointer-events-none')}>
            <AmountsCard d={d} />
            <SummaryCard d={d} />
          </div>
          <StepsLive steps={steps} states={sign.states} error={sign.error} />
          <ConfirmButton
            label={btn.connected && !poolsReady && !sign.busy ? (poolsFailed ? 'The pools did not load. Trying again' : 'Loading pools') : label}
            waiting={sign.waiting}
            disabled={btn.connected && (!d.ready || !poolsReady)}
            onClick={open}
          />
        </div>
      </div>
    </>
  );
}

// ---------------------------------------------------------------- your positions

export function PositionsView({ onOpen, onNew, onCollectAll, onDeposit, onWithdraw }: {
  onOpen: (p: DexPosition) => void;
  onNew: () => void;
  onCollectAll: () => void;
  onDeposit: () => void;
  onWithdraw: () => void;
}) {
  const { positions, closed, dex } = useWorld();
  const account = useDexProto((s) => s.account);
  // nothing read yet: say so, never "no positions" for an account that has some
  const [emptyPositions, emptyBalance] = account === 'loading' ? ['Loading your positions', 'Loading your DEX balance']
    : account === 'failed' ? ['Your positions did not load. Trying again', 'Your DEX balance did not load. Trying again']
      : [undefined, undefined];
  const holdings = dexHoldings(dex);
  const dexUsd = holdings.reduce((a, h) => a + h.amount * h.token.priceUsd, 0);
  const value = positions.reduce((a, p) => a + positionUsd(p), 0);
  const fees = positions.reduce((a, p) => a + feesUsd(p), 0);
  // all time: closed positions' earnings count too (closing one must not lower it)
  const earned = positions.reduce((a, p) => a + earnedUsd(p), 0) + closed.reduce((a, c) => a + c.earnedUsd, 0);
  const inside = positions.filter(inRange).length;
  const n = positions.length;
  return (
    <>
      <Tiles
        rows={[
          { label: 'Total value', value: usd(value), sub: `${n} open ${n === 1 ? 'position' : 'positions'}` },
          {
            label: 'Unclaimed fees',
            value: usd(fees),
            tone: 'text-success',
            sub: `${usd(earned)} earned, all time`,
            action: <button type="button" onClick={onCollectAll} disabled={!positions.some(hasFees)} className={cn(QUIET_SM, 'disabled:pointer-events-none disabled:opacity-40')}>Collect all</button>,
          },
          { label: 'In range', value: `${inside} of ${n}`, sub: `${n - inside} out of range` },
          { label: 'DEX balance', value: usd(dexUsd), sub: `${holdings.length} ${holdings.length === 1 ? 'token' : 'tokens'}` },
        ]}
      />
      <PositionsCard open={positions} closed={closed} onOpen={onOpen} onNew={onNew} empty={emptyPositions} />
      <BalanceCard rows={holdings} total={dexUsd} onDeposit={onDeposit} onWithdraw={onWithdraw} emptyText={emptyBalance} />
    </>
  );
}

export function PositionView({ id, onBack, onDone }: { id: number; onBack: () => void; onDone: (info: DoneInfo) => void }) {
  const w = useWorld();
  const found = w.positions.find((x) => x.id === id);
  const kept = React.useRef(found);
  if (found) kept.current = found;
  // the pool's liquidity bands (the range chart's bars) come with its page's details, not with the pools list
  const detail = usePoolDetail(kept.current?.pool);
  const p = kept.current && detail.pool ? { ...kept.current, pool: detail.pool } : kept.current;
  const [tab, setTab] = React.useState<PositionTab>('add');
  const [from, setFrom] = React.useState<Place>('wallet');
  const [to, setTo] = React.useState<Place>('wallet');
  const [pct, setPct] = React.useState(50);
  const [add, setAdd] = React.useState<AddText>({ base: '', quote: '' });
  const btn = useDexButton();
  const sign = btn.sign;
  if (!p) return null;
  const balanceAt = balanceIn(w);
  const tokens = [p.pool.base, p.pool.quote];
  // wallet first; the DEX balance as the other choice once it holds a token the step takes (add) or anything (remove, collect)
  const addChoice = addView(p, add, 'wallet', balanceAt).needed.some((r) => balanceAt(r.t, 'dex') > 0);
  const payFrom: Place = addChoice ? from : 'wallet';
  const sendChoice = dexHoldings(w.dex).length > 0;
  const sendTo: Place = sendChoice ? to : 'wallet';
  const va = addView(p, add, payFrom, balanceAt);

  let steps: WalletStep[];
  let label: string;
  let ready = true;
  let click: () => void;
  if (tab === 'add') {
    steps = [...(payFrom === 'wallet' ? va.rows.filter((r) => r.amount > 0).map((r) => approveFor(r.t, r.amount)) : []), { label: 'Add liquidity', sub: NO_GAS }];
    label = payFrom === 'wallet' ? 'Approve and add' : 'Add liquidity';
    ready = va.ok;
    click = () => btn.go((c) => addToRun(c, p, va.rows[0]!.amount, va.rows[1]!.amount, payFrom), (run) => {
      const paid = paidIn(run, p.pool.base, p.pool.quote, [va.rows[0]!.amount, va.rows[1]!.amount]);
      onDone({
        title: 'Liquidity added',
        pool: p.pool,
        big: worthText([{ token: p.pool.base, amount: paid[0] }, { token: p.pool.quote, amount: paid[1] }]),
        small: `${pairName(p.pool)} · Position #${p.id}`,
        legs: addLegs(run, va.rows.map((r, i) => ({ t: r.t, asked: r.amount, paid: paid[i]! })), payFrom),
        back: 1,
      });
    });
  } else if (tab === 'remove') {
    const r = removeView(p, pct, sendTo);
    steps = [{ label: 'Confirm remove', sub: NO_GAS }];
    label = r.closes ? 'Remove all and close' : 'Remove';
    ready = pct > 0;
    click = () => btn.go((c) => removeFromRun(c, p, pct, sendTo), (run) => {
      const legs = deliveredLegs(run, r.rows.filter((x) => x.lands > 0).map((x) => ({ token: x.t, amount: x.lands, place: x.place })));
      const closed = run.answer()?.closed ?? r.closes;
      onDone({
        title: closed ? 'Position closed' : 'Liquidity removed',
        pool: p.pool,
        big: worthText(legs.map((l) => ({ token: l.token, amount: Math.abs(l.amount) }))),
        small: `${pairName(p.pool)} · Position #${p.id}`,
        legs,
        back: closed ? 2 : 1,
      });
    });
  } else {
    const c = collectView(p, sendTo);
    steps = [{ label: 'Confirm collect', sub: NO_GAS }];
    label = 'Collect fees';
    ready = hasFees(p);
    click = () => btn.go((k) => collectFromRun(k, p, sendTo), (run) => {
      const legs = deliveredLegs(run, c.rows.filter((x) => x.lands > 0).map((x) => ({ token: x.t, amount: x.lands, place: x.place })));
      onDone({
        title: 'Fees collected',
        pool: p.pool,
        big: worthText(legs.map((l) => ({ token: l.token, amount: Math.abs(l.amount) }))),
        small: `${pairName(p.pool)} · Position #${p.id}`,
        legs,
        back: 1,
      });
    });
  }
  if (!btn.connected) label = 'Connect wallet';

  return (
    <>
      <div className={cn('w-full', sign.busy && LOCK)}><Header p={p} onBack={onBack} /></div>
      <PositionTiles p={p} />
      <div className={COLUMNS}>
        <div data-testid="col-left" className={LEFT}>
          <RangeCard p={p} className="max-lg:order-2 lg:flex-1" />
          <FeesCard p={p} days={p.feesByDay} className="max-lg:order-6 lg:flex-1" />
        </div>
        <div data-testid="col-right" className={POSITION_RIGHT}>
          <TokensCard p={p} className="max-lg:order-1" />
          <div className={cn(CARD, 'max-lg:order-3', sign.busy && LOCK)}>
            <Segmented id="c-position-tab" items={TABS} value={tab} onChange={setTab} />
            <CardSwap id={tab}>
              <div className="flex flex-col gap-y-3">
                {tab === 'add' && <AddBody p={p} add={add} onAdd={setAdd} from={payFrom} onFrom={setFrom} choice={addChoice} balanceAt={balanceAt} />}
                {tab !== 'add' && (
                  <Reveal show={sendChoice} className="pb-3">
                    <PlacePick label="Send to" value={sendTo} onChange={setTo} tokens={tokens} balanceAt={balanceAt} />
                  </Reveal>
                )}
                {tab === 'remove' && <RemoveBody p={p} pct={pct} onPct={setPct} to={sendTo} />}
                {tab === 'collect' && <CollectBody p={p} to={sendTo} />}
              </div>
            </CardSwap>
          </div>
          <StepsLive steps={steps} states={sign.states} error={sign.error} className="max-lg:order-4" />
          <div className="max-lg:order-5">
            <ConfirmButton label={sign.busy && !sign.waiting ? undefined : label} waiting={sign.waiting} disabled={btn.connected && !ready} onClick={click} />
          </div>
        </div>
      </div>
    </>
  );
}

/** Collect all: every position's unclaimed fees in one go, a wallet step a position. */
export function CollectAllView({ onBack, onDone }: { onBack: () => void; onDone: (info: DoneInfo) => void }) {
  const w = useWorld();
  const [to, setTo] = React.useState<Place>('wallet');
  const btn = useDexButton();
  const sign = btn.sign;
  const balanceAt = balanceIn(w);
  const sendChoice = dexHoldings(w.dex).length > 0;
  const sendTo: Place = sendChoice ? to : 'wallet';
  const list = w.positions.filter(hasFees).map((p) => ({ p, c: collectView(p, sendTo) }));
  // what lands per token and place, all positions together (a total too small for the ledger fee stays in the DEX balance)
  const byToken = new Map<string, { t: DexToken; lands: number; fee: number; place: Place }>();
  for (const { c } of list) for (const r of c.rows) {
    const key = `${r.t.ledger}:${r.place}`;
    const e = byToken.get(key) ?? { t: r.t, lands: 0, fee: 0, place: r.place };
    byToken.set(key, { ...e, lands: e.lands + r.lands, fee: e.fee + r.fee });
  }
  const rows = [...byToken.values()];
  const tokens = [...new Map(rows.map((r) => [r.t.ledger, r.t])).values()];
  const steps: WalletStep[] = list.map(({ p }) => ({ label: `Collect #${p.id}`, sub: NO_GAS }));
  const click = () => btn.go((c) => chain(list.map(({ p }) => collectFromRun(c, p, sendTo))), (run) => {
    const legs = deliveredLegs(run, rows.filter((r) => r.lands > 0).map((r) => ({ token: r.t, amount: r.lands, place: r.place })));
    onDone({
      title: 'Fees collected',
      big: worthText(legs.map((l) => ({ token: l.token, amount: Math.abs(l.amount) }))),
      small: `From ${list.length} ${list.length === 1 ? 'position' : 'positions'}`,
      legs,
      back: 2,
    });
  });
  const fees = rows.filter((r) => r.fee > 0).map((r) => amt(r.fee, r.t)).join(', ') || 'None';
  return (
    <>
      <div className={cn('w-full', BACK, sign.busy && LOCK)}><BoxHeader title="Collect all" onBack={onBack} /></div>
      <div className={cn(CARD, 'w-full', sign.busy && LOCK)}>
        <Reveal show={sendChoice} className="pb-3">
          <PlacePick label="Send to" value={sendTo} onChange={setTo} tokens={tokens} balanceAt={balanceAt} />
        </Reveal>
        <DetailRow k="You receive">{worthText(rows.map((r) => ({ token: r.t, amount: r.lands })))}</DetailRow>
        {list.map(({ p, c }) => (
          <div key={p.id} className="flex flex-col gap-0.5 text-sm md:flex-row md:items-center md:justify-between md:gap-3">
            <span className="min-w-0 truncate text-secondary">{pairName(p.pool)} #{p.id}</span>
            <span className="font-semibold text-white md:shrink-0 md:text-right">{c.rows.map((r) => `${amt(r.lands, r.t)}${keptNote(r, sendTo)}`).join(', ')}</span>
          </div>
        ))}
        <div className={cn(HAIRLINE, 'flex flex-col')}>
          <DetailRow k="Ledger fees">{fees}</DetailRow>
          <DetailRow k="Positions">Stay open</DetailRow>
          <DetailRow k="Send to"><MoneyLine where={sendTo} /></DetailRow>
        </div>
      </div>
      <StepsLive steps={steps} states={sign.states} error={sign.error} className="w-full" />
      <ConfirmButton label={sign.busy && !sign.waiting ? undefined : btn.connected ? 'Collect fees' : 'Connect wallet'} waiting={sign.waiting} disabled={btn.connected && !list.length} onClick={click} />
    </>
  );
}

// ---------------------------------------------------------------- DEX balance

/** Typed text as raw units; null when it does not parse (more decimals than the token has, say). */
function rawText(text: string, decimals: number): bigint | null {
  try {
    return text.trim() === '' ? 0n : parseUnits(text, decimals);
  } catch {
    return null;
  }
}

export interface MoveState { kind: MoveKind; symbol: TokenSymbol; text: string }

export function BalanceView({ move, setMove, onBack, onPick, onDone }: {
  move: MoveState;
  setMove: (f: (m: MoveState) => MoveState) => void;
  onBack: () => void;
  onPick: () => void;
  onDone: (info: DoneInfo) => void;
}) {
  const w = useWorld();
  const btn = useDexButton();
  const sign = btn.sign;
  const holdings = dexHoldings(w.dex);
  const total = holdings.reduce((a, h) => a + h.amount * h.token.priceUsd, 0);
  const t = tokenOrStandIn(move.symbol);
  const deposit = move.kind === 'deposit';
  const amount = typed(move.text);
  // a deposit pays the approval's ledger fee and the transfer's; a withdrawal one, from the DEX balance
  const inWallet = w.wallet[move.symbol] ?? 0;
  const inDex = w.dex[move.symbol] ?? 0;
  const balance = deposit ? inWallet : inDex;
  const fees = deposit ? 2 * ledgerFee(t) : ledgerFee(t);
  // Max and the check work in raw units: a rounded float can ask for a little more than the place holds
  const maxRaw = moveMaxRaw(t, deposit);
  const max = whole(maxRaw, t.decimals);
  const over = (rawText(move.text, t.decimals) ?? 0n) > maxRaw;
  // nothing typed, nothing charged: the fee row still says what one would cost
  const charged = amount > 0 ? fees : 0;
  const steps: WalletStep[] = deposit ? [approveFor(t, amount), { label: 'Confirm deposit', sub: NO_GAS }] : [{ label: 'Confirm withdrawal', sub: NO_GAS }];
  const setKind = (k: MoveKind) => setMove((m) => {
    // a withdrawal names a token the DEX balance holds
    const held = k === 'withdraw' && !((w.dex[m.symbol] ?? 0) > 0) && holdings[0] ? sym(holdings[0].token) : m.symbol;
    return { kind: k, symbol: held, text: '' };
  });
  const click = () => btn.go((c) => (deposit ? depositRunFor(c, t, amount) : withdrawRunFor(c, t, amount)), () => {
    setMove((m) => ({ ...m, text: '' }));
    onDone({
      title: deposit ? 'Deposited' : 'Withdrawn',
      token: t,
      big: amt(amount, t),
      small: deposit ? 'Added to your DEX balance' : 'Sent to your wallet',
      legs: deposit
        ? [{ token: t, amount: -(amount + fees), place: 'wallet' }, { token: t, amount, place: 'dex' }]
        : [{ token: t, amount: -(amount + fees), place: 'dex' }, { token: t, amount, place: 'wallet' }],
      back: 1,
    });
  });
  return (
    <>
      <div className={cn('w-full', BACK, sign.busy && LOCK)}><BoxHeader title="DEX balance" onBack={onBack} /></div>
      <div className={COLUMNS}>
        <div data-testid="col-left" className={LEFT}>
          <TotalCard className="max-lg:order-1" rows={holdings} total={total} />
          <RecentCard moves={w.moves} className="max-lg:order-5 lg:flex-1" />
        </div>
        <div data-testid="col-right" className={RIGHT}>
          <div className={cn(CARD, 'max-lg:order-2', sign.busy && LOCK)}>
            <Segmented id="c-balance-kind" items={KINDS} value={move.kind} onChange={setKind} />
            <AmountBox
              t={t}
              text={move.text}
              onText={(x) => setMove((m) => ({ ...m, text: x }))}
              usdText={usdFor(amount, t)}
              balanceText={amountText(balance, t)}
              onMax={() => setMove((m) => ({ ...m, text: maxRaw > 0n ? formatUnits(maxRaw, t.decimals).replace(/,/g, '') : '' }))}
              message={over ? (deposit ? `Not enough ${t.symbol} in your wallet` : `Up to ${amt(max, t)}`) : undefined}
              pick
              onPick={onPick}
            />
            <div className={cn(HAIRLINE, 'flex flex-col')}>
              <DetailRow k={deposit ? 'Ledger fees' : 'Ledger fee'}>{amt(fees, t)}</DetailRow>
              <DetailRow k={deposit ? 'Your wallet pays' : 'DEX balance pays'}>{amt(amount + charged, t)}</DetailRow>
              <DetailRow k={deposit ? 'DEX balance gets' : 'Your wallet gets'}>{amt(amount, t)}</DetailRow>
              <DetailRow k={deposit ? 'DEX balance after' : 'Left in DEX balance'}>{amt(deposit ? inDex + amount : Math.max(0, inDex - amount - charged), t)}</DetailRow>
              <DetailRow k={deposit ? 'From' : 'Send to'}><MoneyLine where="wallet" /></DetailRow>
              {!deposit && <DetailRow k="Arrives">Right away</DetailRow>}
            </div>
          </div>
          <StepsLive steps={steps} states={sign.states} error={sign.error} className="max-lg:order-3 lg:flex-1" />
          <div className="max-lg:order-4">
            <ConfirmButton
              label={sign.busy && !sign.waiting ? undefined : !btn.connected ? 'Connect wallet' : deposit ? 'Deposit' : 'Withdraw'}
              waiting={sign.waiting}
              disabled={btn.connected && (amount <= 0 || over)}
              onClick={click}
            />
          </div>
        </div>
      </div>
    </>
  );
}

// ---------------------------------------------------------------- token pages, done

/** The token picker of a new position's pair: every token, with what the wallet holds. */
export function PairTokenView({ picked, onPick, onBack }: { picked: TokenSymbol; onPick: (s: TokenSymbol) => void; onBack: () => void }) {
  const w = useWorld();
  const balanceAt = balanceIn(w);
  const tokens = tokenList().sort((a, b) => balanceAt(b, 'wallet') * b.priceUsd - balanceAt(a, 'wallet') * a.priceUsd);
  return <TokenPage title="Select token" tokens={tokens} picked={picked} place="wallet" balanceAt={balanceAt} onPick={onPick} onBack={onBack} />;
}

/** The token picker of a deposit (what the wallet holds) or a withdrawal (what the DEX balance holds). */
export function MoveTokenView({ move, onPick, onBack }: { move: MoveState; onPick: (s: TokenSymbol) => void; onBack: () => void }) {
  const w = useWorld();
  const balanceAt = balanceIn(w);
  const place: Place = move.kind === 'deposit' ? 'wallet' : 'dex';
  const all = tokenList().sort((a, b) => balanceAt(b, place) * b.priceUsd - balanceAt(a, place) * a.priceUsd);
  const tokens = place === 'dex' ? all.filter((t) => balanceAt(t, 'dex') > 0) : all;
  return <TokenPage title="Select token" tokens={tokens} picked={move.symbol} place={place} balanceAt={balanceAt} onPick={onPick} onBack={onBack} />;
}

export function DoneView({ info, onDone, onView }: { info: DoneInfo; onDone: () => void; onView?: () => void }) {
  return <DonePage done={info} onDone={onDone} onView={onView} />;
}
