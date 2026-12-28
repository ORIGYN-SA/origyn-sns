// The DEX's swaps as orders, for History and the Scanner (lib/api/watcher.ts asks this file only in a build with the DEX).
// A swap on the DEX ends in the call that makes it, so its row is a delivered swap: `dex-<event id>`, its sides on ICP,
// no gas and no Swapic fee. The quoter keeps the DEX's record (/dex/activity: one owner's swaps or everyone's, a page at a
// time), and an id `dex-<n>` answers its status, its steps and its Scanner row from that one event.
//
// History, the Scanner's feed and its wallet search are each one list from several sources: the watcher's pages and the
// DEX swaps of each wallet (of everyone, for the feed). mergedPage takes the newest row of them all, again and again, until
// the page is full, and its cursor says where each source stands: the watcher's page and the last row taken from it, and
// each DEX source's last event. So no row is skipped and none is cut off, however many come before it.
import { ICP_CHAIN } from '@/config';
import { ApiError } from '@/lib/api/http';
import type * as W from '@/lib/api/watcher-types';
import { isIcpPrincipal } from '@/lib/validation';
import { allDexTokens, dexActivity, type ActivityRow as DexEvent, type DexTokenRow } from './api/quoter';

const PREFIX = 'dex-';
const TOKENS_FRESH_MS = 60_000;
/** The rows of a merged page: a watcher page's. A DEX source is read as many at a time, all a page can take from it. */
export const PAGE = 50;

export const isDexOrderId = (id: string): boolean => id.startsWith(PREFIX) && /^\d+$/.test(id.slice(PREFIX.length));

let tokens: { at: number; byLedger: Promise<Map<string, DexTokenRow>> } | null = null;

/** The DEX's tokens by ledger (symbol and decimals for the rows), asked at most once a minute. */
function tokenTable(): Promise<Map<string, DexTokenRow>> {
  if (!tokens || Date.now() - tokens.at > TOKENS_FRESH_MS) {
    const byLedger = allDexTokens().then((a) => new Map(a.tokens.map((t) => [t.ledger, t])));
    byLedger.catch(() => {
      tokens = null;
    });
    tokens = { at: Date.now(), byLedger };
  }
  return tokens.byLedger;
}

/** A swap event as a delivered swap order; anything else (or a token the DEX no longer lists) is no order. */
export function orderOfEvent(e: DexEvent, byLedger: Map<string, DexTokenRow>): W.ActivityRow | null {
  if (e.kind !== 'swap') return null;
  const paid = e.legs.find((l) => l.direction === 'in');
  const got = e.legs.find((l) => l.direction === 'out');
  const tin = paid && byLedger.get(paid.ledger);
  const tout = got && byLedger.get(got.ledger);
  if (!paid || !got || !tin || !tout) return null;
  const at = secondOf(e);
  const side = (t: DexTokenRow, amount: string): W.Side => ({
    chain: ICP_CHAIN, token: t.ledger, symbol: t.symbol, decimals: t.decimals, amount, amountMin: null, wallet: e.owner, tx: null, block: null,
  });
  return {
    id: `${PREFIX}${e.eventId}`, kind: 'swap', outcome: 'delivered', stage: 'delivered', createdAt: at, endedAt: at, etaAt: null, gasMode: null,
    startedAt: at, deliveredAt: at, tookS: null, from: side(tin, paid.amount), to: side(tout, got.amount), feeUsdc: null, payoutId: null,
    reason: null, reasonCode: null, refund: null, direction: 'self', viaMinter: false,
  };
}

/** An event's time as an order row's: whole seconds. */
const secondOf = (e: DexEvent) => Math.floor(e.at / 1000);

/** One event by its id, as an order (the activity list newest first, from just after it). */
async function orderById(id: string): Promise<W.ActivityRow> {
  const n = Number(id.slice(PREFIX.length));
  const page = await dexActivity({ before: n + 1, limit: 1 });
  const e = page.activity[0];
  const row = e && e.eventId === n ? orderOfEvent(e, await tokenTable()) : null;
  if (!row) throw new ApiError(404, 'unknownOrder', 'no such DEX swap', `/dex/activity?before=${n + 1}`);
  return row;
}

export async function dexOrder(id: string): Promise<W.OrderStatusAnswer> {
  const r = await orderById(id);
  return {
    orderId: r.id, status: 'delivered', srcTx: null, dstTx: null, amountOut: r.to.amount, token: r.to.token, refunded: false,
    outcome: 'delivered', stage: 'delivered', fromChain: ICP_CHAIN, toChain: ICP_CHAIN, etaAt: null, refund: null,
    startedAt: r.startedAt ?? null, deliveredAt: r.deliveredAt ?? null, tookS: null,
  };
}

export async function dexSteps(id: string): Promise<W.StepsAnswer> {
  const r = await orderById(id);
  const atMs = r.createdAt * 1000;
  const step = (s: W.StepName, side: W.Side | null): W.StepRow => ({
    step: s, state: 'done', chain: ICP_CHAIN, atMs, tx: null, block: null, amount: side?.amount ?? null, token: side?.token ?? null, reason: null,
  });
  return {
    id: r.id, kind: 'swap', outcome: 'delivered', startedAt: r.startedAt ?? null, deliveredAt: r.deliveredAt ?? null, tookS: null,
    steps: [step('signed', null), step('sent', r.from), step('delivered', r.to)],
  };
}

// ---------------------------------------------------------------- one list from several sources

/** A page of the watcher's list (History's, the Scanner feed's or a search's) from its cursor: none for the newest. */
export type WatcherRead = (cursor: string | undefined) => Promise<{ rows: W.ActivityRow[]; next: string | null }>;
/** A page of one DEX source's swaps, newest first, before an event: none for the newest. */
export type DexRead = (before: number | undefined) => Promise<{ events: DexEvent[]; next: number | null }>;

/** Where a merged list stands. The watcher: the page it is in (none: the newest) and the id of the last row taken from that
 *  page (none: none yet), or done. Each DEX source by its key: the last event taken (none: none yet), or done. */
interface Place {
  w: { c?: string; after?: string } | 'done';
  d: Record<string, number | 'done'>;
}

function readPlace(cursor: string | undefined): Place {
  if (cursor === undefined) return { w: {}, d: {} };
  try {
    const p = JSON.parse(cursor) as Place;
    if (p && typeof p === 'object' && p.w && p.d) return p;
  } catch {
    // below
  }
  throw new ApiError(400, 'badCursor', 'not a cursor this list wrote', 'merged list');
}

/** The watcher's rows, a page at a time, from where the list stands. */
class WatcherSource {
  private rows: W.ActivityRow[] = [];
  private page: string | undefined;
  private after: string | undefined;
  private next: string | null = null;
  private read = false;
  private done: boolean;

  constructor(private readonly ask: WatcherRead, at: Place['w']) {
    this.done = at === 'done';
    if (at !== 'done') {
      this.page = at.c;
      this.after = at.after;
    }
  }

  /** Its next row, read first when none is at hand; null once it has none left. */
  async head(): Promise<W.ActivityRow | null> {
    while (!this.done && this.rows.length === 0) {
      if (this.read) {
        if (this.next === null) {
          this.done = true;
          break;
        }
        this.page = this.next;
        this.after = undefined;
      }
      const p = await this.ask(this.page);
      this.read = true;
      this.next = p.next;
      // the page the list stands in is asked again: the rows after the last one taken. A row it no longer holds (more new
      // rows than a page came in above it) gives the whole page again, and the list drops the rows it already has.
      const i = this.after === undefined ? -1 : p.rows.findIndex((r) => r.id === this.after);
      this.rows = p.rows.slice(i + 1);
    }
    return this.rows[0] ?? null;
  }

  take(): W.ActivityRow {
    const r = this.rows.shift()!;
    this.after = r.id;
    return r;
  }

  place(): Place['w'] {
    if (this.done || (this.read && this.rows.length === 0 && this.next === null)) return 'done';
    if (this.read && this.rows.length === 0) return { c: this.next! };
    return { ...(this.page !== undefined ? { c: this.page } : {}), ...(this.after !== undefined ? { after: this.after } : {}) };
  }
}

/** One DEX source's swaps, a page at a time, from where the list stands. A read that fails leaves it where it stood. */
class DexSource {
  private events: DexEvent[] = [];
  private next: number | null = null;
  private read = false;
  private done: boolean;
  private before: number | undefined;
  failed: unknown = null;

  constructor(private readonly ask: DexRead, at: number | 'done' | undefined) {
    this.done = at === 'done';
    this.before = typeof at === 'number' ? at : undefined;
  }

  async head(): Promise<DexEvent | null> {
    while (!this.done && this.failed === null && this.events.length === 0) {
      if (this.read && this.next === null) {
        this.done = true;
        break;
      }
      try {
        const p = await this.ask(this.before);
        this.read = true;
        this.events = p.events;
        this.next = p.next;
      } catch (e) {
        this.failed = e;
      }
    }
    return this.failed === null ? this.events[0] ?? null : null;
  }

  take(): DexEvent {
    const e = this.events.shift()!;
    this.before = e.eventId;
    return e;
  }

  /** Never moved on by this page: a source that failed is asked again from where it stood. */
  fail(e: unknown) {
    this.failed = e;
  }

  /** Where the next page takes it up. A source at its end stays there, whatever failed on this page. */
  place(): number | 'done' | undefined {
    if (this.done || (this.read && this.events.length === 0 && this.next === null)) return 'done';
    return this.before;
  }
}

/**
 * A page of the list the watcher and the DEX sources make together, newest first: from `cursor` (none: the newest), at
 * most PAGE rows, and the cursor of the page after it (null once every source is done). On a tie in time the watcher's row
 * comes first, then the DEX sources' in the order given: one fixed rule, so the list is the same each time it is asked.
 * A DEX source that fails is left out of the page, where it stood, and asked again by the next one; a page that has
 * nothing else to show fails, so the list waits before it asks again.
 */
export async function mergedPage(cursor: string | undefined, watcher: WatcherRead, dex: [key: string, read: DexRead][]): Promise<{ rows: W.ActivityRow[]; next: string | null }> {
  const at = readPlace(cursor);
  const w = new WatcherSource(watcher, at.w);
  const sources = dex.map(([key, read]) => [key, new DexSource(read, at.d[key])] as const);
  const byLedger = await tokenTable().catch((e: unknown) => {
    for (const [, s] of sources) s.fail(e);
    return new Map<string, DexTokenRow>();
  });
  const rows: W.ActivityRow[] = [];
  while (rows.length < PAGE) {
    const [wh, ...heads] = await Promise.all([w.head(), ...sources.map(([, s]) => s.head())]);
    let pick = -1;
    let time = wh?.createdAt ?? -Infinity;
    heads.forEach((h, i) => {
      if (h && secondOf(h) > time) {
        pick = i;
        time = secondOf(h);
      }
    });
    if (pick === -1) {
      if (!wh) break;
      rows.push(w.take());
    } else {
      const row = orderOfEvent(sources[pick]![1].take(), byLedger);
      if (row) rows.push(row);
    }
  }
  const failed = sources.find(([, s]) => s.failed !== null)?.[1].failed;
  if (failed !== undefined && rows.length === 0) throw failed;
  const place: Place = { w: w.place(), d: {} };
  for (const [key, s] of sources) {
    const p = s.place();
    if (p !== undefined) place.d[key] = p;
  }
  const finished = place.w === 'done' && sources.every(([key]) => place.d[key] === 'done');
  return { rows, next: finished ? null : JSON.stringify(place) };
}

/** The older watcher pages the merged lists read in the last minute, so that the next page does not ask again for the page
 *  it stands in: the wallet lookups share a 20 a minute bucket (contract 1.6). The newest page (no cursor) is always asked:
 *  it is the live one. */
const KEEP_MS = 60_000;
const KEEP_MAX = 16;
const kept = new Map<string, { at: number; answer: Promise<unknown> }>();

/** Forgets the kept watcher pages (tests). */
export function forgetWatcherPages(): void {
  kept.clear();
}

/** `ask`, with the answers for older pages kept a minute, by `list` (which list and whose) and cursor. */
function keep<T>(list: string, ask: (cursor: string | undefined) => Promise<T>): (cursor: string | undefined) => Promise<T> {
  return (cursor) => {
    if (cursor === undefined) return ask(cursor);
    const key = `${list}\n${cursor}`;
    const hit = kept.get(key);
    if (hit && Date.now() - hit.at < KEEP_MS) return hit.answer as Promise<T>;
    const answer = ask(cursor);
    kept.set(key, { at: Date.now(), answer });
    answer.catch(() => {
      if (kept.get(key)?.answer === answer) kept.delete(key);
    });
    while (kept.size > KEEP_MAX) kept.delete(kept.keys().next().value!);
    return answer;
  };
}

/** One owner's swaps (its default account), or everyone's for `null`, as a DEX source. */
const swapsOf = (owner: string | null): DexRead => (before) =>
  dexActivity({ owner: owner ?? undefined, kind: 'swap', before, limit: PAGE }).then((a) => ({ events: a.activity, next: a.next }));

/** The ICP principals among wallets, once each: whose DEX swaps a wallet list shows. */
const ownersOf = (wallets: string[]) => [...new Set(wallets.filter((w) => isIcpPrincipal(w)))];

/** History's and the Scanner's wallet lists: the wallets' orders and their DEX swaps, one list. With no ICP wallet the
 *  watcher's pages come as they are, its own cursors and all. */
export async function walletOrders(wallets: string[], cursor: string | undefined, ask: (cursor: string | undefined) => Promise<W.OrdersPage>): Promise<W.OrdersPage> {
  const owners = ownersOf(wallets);
  if (!owners.length) return ask(cursor);
  const read = keep(`orders\n${wallets.join(',')}`, ask);
  const page = await mergedPage(cursor, (c) => read(c).then((p) => ({ rows: p.orders, next: p.nextCursor })), owners.map((o) => [o, swapsOf(o)]));
  return { orders: page.rows, nextCursor: page.next };
}

/** The Scanner's feed with everyone's DEX swaps in it (swaps and all kinds only; stakes and withdrawals come as they are). */
export async function scannerFeed(
  cursor: string | undefined, kind: 'swap' | 'stake' | 'withdraw' | undefined, ask: (cursor: string | undefined) => Promise<W.ScannerPage>,
): Promise<W.ScannerPage> {
  if (kind && kind !== 'swap') return ask(cursor);
  const read = keep(`scanner\n${kind ?? ''}`, ask);
  const page = await mergedPage(cursor, (c) => read(c).then((p) => ({ rows: p.items, next: p.nextCursor })), [['', swapsOf(null)]]);
  return { items: page.rows, nextCursor: page.next };
}

/** The Scanner's search: a `dex-<n>` id is that swap; an ICP principal's answer takes its DEX swaps too, one list. */
export async function dexSearch(q: string, cursor: string | undefined, ask: (cursor: string | undefined) => Promise<W.SearchAnswer>): Promise<W.SearchAnswer> {
  const text = q.trim();
  if (isDexOrderId(text)) {
    const row = await orderById(text).catch(() => null);
    return { q: text, match: row ? 'order' : 'none', items: row ? [row] : [], nextCursor: null };
  }
  if (!isIcpPrincipal(text)) return ask(cursor);
  // the watcher's own word on the search (asked unless the list is past its end)
  const first: { answer?: W.SearchAnswer } = {};
  const read = keep(`search\n${text}`, ask);
  const page = await mergedPage(
    cursor,
    (c) => read(c).then((a) => ((first.answer ??= a), { rows: a.items, next: a.nextCursor })),
    [[text, swapsOf(text)]],
  );
  const said = first.answer?.match;
  const match = said && said !== 'none' ? said : page.rows.length ? 'wallet' : 'none';
  return { q: first.answer?.q ?? text, match, items: page.rows, nextCursor: page.next };
}
