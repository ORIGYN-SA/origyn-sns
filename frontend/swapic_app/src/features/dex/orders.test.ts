import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { ActivityRow, OrdersPage, ScannerPage, SearchAnswer } from '@/lib/api/watcher-types';
import type { ActivityAsk, ActivityRow as DexEvent, DexTokenRow } from './api/quoter';
import { PAGE, dexSearch, forgetWatcherPages, isDexOrderId, mergedPage, orderOfEvent, scannerFeed, walletOrders } from './orders';

const ICP = 'ryjl3-tyaaa-aaaaa-aaaba-cai';
const USDC = 'xevnm-gaaaa-aaaar-qafnq-cai';
const ME = 'ncvim-46kjy-dhw4k-tzxj2-mj7z7-p63rq-g3zcu-6hswp-7vdtj-33ik7-cqe';
const OTHER = 'aaaaa-aa';
const tokenRows: DexTokenRow[] = [
  { ledger: ICP, symbol: 'ICP', decimals: 8, fee: '10000', priceUsd: '5', paused: false },
  { ledger: USDC, symbol: 'ckUSDC', decimals: 6, fee: '10000', priceUsd: '1', paused: false },
];
const byLedger = new Map(tokenRows.map((t) => [t.ledger, t]));

// the quoter: every DEX event, oldest first, answered as /dex/activity does (its filters, newest first, `next`)
const quoter = vi.hoisted(() => ({ events: [] as DexEvent[], fail: 0, tokensFail: 0, asked: [] as ActivityAsk[] }));
vi.mock('./api/quoter', () => ({
  allDexTokens: async () => {
    if (quoter.tokensFail > 0) {
      quoter.tokensFail -= 1;
      throw new Error('tokens down');
    }
    return { tip: 1, tokens: tokenRows };
  },
  dexActivity: async (q: ActivityAsk) => {
    quoter.asked.push(q);
    if (quoter.fail > 0) {
      quoter.fail -= 1;
      throw new Error('quoter down');
    }
    const limit = q.limit ?? 50;
    const rows = quoter.events
      .filter((e) => (q.owner === undefined || e.owner === q.owner) && (q.kind === undefined || e.kind === q.kind) && (q.before === undefined || e.eventId < q.before))
      .reverse();
    const page = rows.slice(0, limit);
    return { tip: quoter.events.length, activity: page, next: rows.length > limit ? page.at(-1)!.eventId : null };
  },
}));

const swapAt = (eventId: number, atS: number, owner: string, kind: DexEvent['kind'] = 'swap'): DexEvent => ({
  eventId, at: atS * 1000 + 250, kind, owner, pool: { token0: ICP, token1: USDC, fee: 3000 }, positionId: null, usd: '5',
  legs: [
    { ledger: ICP, amount: '100000000', direction: 'in', place: 'wallet' },
    { ledger: USDC, amount: '4970000', direction: 'out', place: 'wallet' },
  ],
});
const order = (id: string, createdAt: number) => ({ id, createdAt, outcome: 'delivered' }) as ActivityRow;
const ids = (rows: ActivityRow[]) => rows.map((r) => r.id);

/** The watcher: its rows newest first, pages of 50 after a row (its cursor names the last row of the page before). */
function watcher(rows: ActivityRow[]) {
  const asked: (string | undefined)[] = [];
  const ask = async (cursor: string | undefined): Promise<OrdersPage> => {
    asked.push(cursor);
    const from = cursor === undefined ? 0 : rows.findIndex((r) => r.id === cursor) + 1;
    const page = rows.slice(from, from + 50);
    return { orders: page, nextCursor: from + 50 < rows.length ? page.at(-1)!.id : null };
  };
  return { rows, ask, asked };
}

/** Every page from the first, as the list asks them: the pages' rows. */
async function everyPage(read: (cursor: string | undefined) => Promise<{ rows: ActivityRow[]; next: string | null }>) {
  const pages: ActivityRow[][] = [];
  let cursor: string | undefined;
  for (let n = 0; n < 100; n++) {
    const p = await read(cursor);
    pages.push(p.rows);
    if (p.next === null) return pages;
    cursor = p.next;
  }
  throw new Error('the list never ends');
}

const history = (w: ReturnType<typeof watcher>, wallets: string[]) => (cursor: string | undefined) =>
  walletOrders(wallets, cursor, w.ask).then((p) => ({ rows: p.orders, next: p.nextCursor }));

/** 250 swaps of mine, 110 other actions of mine and 40 swaps of someone else's, over the same months as 120 orders. */
function mixedHistory() {
  let mineSoFar = 0;
  for (let i = 0; i < 400; i++) {
    const owner = i % 10 === 3 ? OTHER : ME;
    const kind = owner === ME && mineSoFar++ % 36 < 11 ? 'add' : 'swap';
    quoter.events.push(swapAt(i, 1_000_000 + i * 600, owner, kind));
  }
  return watcher(Array.from({ length: 120 }, (_, i) => order(`o${i}`, 1_000_000 + 400 * 600 - i * 2_000 - 7)));
}

beforeEach(() => {
  quoter.events = [];
  quoter.fail = 0;
  quoter.tokensFail = 0;
  quoter.asked = [];
  forgetWatcherPages();
});

describe('a DEX swap as an order', () => {
  const swap = swapAt(41, 1_700_000_000, OTHER);

  it('is a delivered ICP swap with the amounts paid and received', () => {
    const o = orderOfEvent(swap, byLedger)!;
    expect(o.id).toBe('dex-41');
    expect(o.kind).toBe('swap');
    expect(o.outcome).toBe('delivered');
    expect(o.createdAt).toBe(1_700_000_000);
    expect([o.from.symbol, o.from.amount, o.to.symbol, o.to.amount]).toEqual(['ICP', '100000000', 'ckUSDC', '4970000']);
    expect(o.feeUsdc).toBeNull();
    expect(o.gasMode).toBeNull();
  });
  it('leaves out other events and tokens the DEX does not list', () => {
    expect(orderOfEvent({ ...swap, kind: 'deposit' }, byLedger)).toBeNull();
    expect(orderOfEvent(swap, new Map([[ICP, byLedger.get(ICP)!]]))).toBeNull();
  });
  it('knows its ids', () => {
    expect(isDexOrderId('dex-41')).toBe(true);
    expect(isDexOrderId('dex-')).toBe(false);
    expect(isDexOrderId('payout-41')).toBe(false);
  });
});

describe('History with the DEX, a page at a time', () => {
  it('shows every swap once, newest first, however many other DEX actions come between', async () => {
    const w = mixedHistory();
    const mine = quoter.events.filter((e) => e.owner === ME && e.kind === 'swap');
    expect(mine.length).toBe(250);
    const pages = await everyPage(history(w, [ME, '0x1111111111111111111111111111111111111111']));
    const all = pages.flat();
    expect(new Set(ids(all)).size).toBe(all.length);
    expect(new Set(ids(all))).toEqual(new Set([...w.rows.map((r) => r.id), ...mine.map((e) => `dex-${e.eventId}`)]));
    expect(all.every((r, i) => i === 0 || all[i - 1]!.createdAt >= r.createdAt)).toBe(true);
    expect(pages.slice(0, -1).every((p) => p.length === PAGE)).toBe(true);
    expect(pages.at(-1)!.length).toBeLessThanOrEqual(PAGE);
    // only my swaps were asked for
    expect(quoter.asked.every((q) => q.owner === ME && q.kind === 'swap')).toBe(true);
  });

  it('asks the watcher for each older page once, though a page ends inside one', async () => {
    const w = mixedHistory();
    await everyPage(history(w, [ME]));
    const older = w.asked.filter((c) => c !== undefined);
    expect(older.length).toBeGreaterThan(0);
    expect(new Set(older).size).toBe(older.length);
  });

  it('keeps a DEX source that ran out where it is when the token list fails on a later page', async () => {
    // three swaps of mine newer than every order: the DEX source is done after the first page
    for (let i = 0; i < 3; i++) quoter.events.push(swapAt(i, 90_000 + i, ME));
    const w = watcher(Array.from({ length: 150 }, (_, i) => order(`o${i}`, 80_000 - i)));
    const first = await walletOrders([ME], undefined, w.ask);
    expect(JSON.parse(first.nextCursor!).d[ME]).toBe('done');
    // a minute later the DEX's token list fails once
    const clock = vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 61_000);
    quoter.tokensFail = 1;
    try {
      const second = await walletOrders([ME], first.nextCursor!, w.ask);
      expect(JSON.parse(second.nextCursor!).d[ME]).toBe('done');
      const rest = await everyPage((c) => walletOrders([ME], c ?? second.nextCursor!, w.ask).then((p) => ({ rows: p.orders, next: p.nextCursor })));
      const all = [...first.orders, ...second.orders, ...rest.flat()];
      expect(new Set(ids(all)).size).toBe(all.length);
      expect(all.length).toBe(153);
      expect(quoter.asked.length).toBe(1);
    } finally {
      clock.mockRestore();
    }
  });

  it('pages a wallet with no orders but DEX swaps from the first page', async () => {
    for (let i = 0; i < 130; i++) quoter.events.push(swapAt(i, 2_000_000 + i, ME));
    const pages = await everyPage(history(watcher([]), [ME]));
    expect(pages.map((p) => p.length)).toEqual([50, 50, 30]);
    expect(ids(pages[0]!).slice(0, 2)).toEqual(['dex-129', 'dex-128']);
  });

  it('keeps two rows of one second at a page edge', async () => {
    // 49 orders, then an order and a swap in one second, then more of both: the page edge falls inside that second
    const rows = Array.from({ length: 49 }, (_, i) => order(`o${i}`, 5_000 - i));
    rows.push(order('edge', 4_000), order('older', 3_000));
    quoter.events.push(swapAt(0, 2_500, ME), swapAt(1, 4_000, ME));
    const pages = await everyPage(history(watcher(rows), [ME]));
    expect(pages[0]!.length).toBe(PAGE);
    expect(ids(pages[0]!).at(-1)).toBe('edge');
    expect(ids(pages.flat())).toEqual([...rows.slice(0, 50).map((r) => r.id), 'dex-1', 'older', 'dex-0']);
  });

  it('misses no row when new orders come in above a page already shown', async () => {
    for (let i = 0; i < 60; i++) quoter.events.push(swapAt(i, 10_000 + i * 10, ME));
    const rows = Array.from({ length: 90 }, (_, i) => order(`o${i}`, 10_605 - i * 7));
    const w = watcher(rows);
    const first = await walletOrders([ME], undefined, w.ask);
    // three new orders above everything
    rows.unshift(order('new2', 20_002), order('new1', 20_001), order('new0', 20_000));
    const rest = await everyPage((c) => walletOrders([ME], c ?? first.nextCursor!, w.ask).then((p) => ({ rows: p.orders, next: p.nextCursor })));
    const all = [...first.orders, ...rest.flat()];
    expect(ids(all).filter((id) => id.startsWith('new'))).toEqual([]);
    expect(new Set(ids(all)).size).toBe(all.length);
    expect(all.length).toBe(150);
  });

  it('asks a DEX source that failed again with the next page', async () => {
    for (let i = 0; i < 80; i++) quoter.events.push(swapAt(i, 30_000 + i * 10, ME));
    const w = watcher(Array.from({ length: 100 }, (_, i) => order(`o${i}`, 30_805 - i * 9)));
    const first = await walletOrders([ME], undefined, w.ask);
    quoter.fail = 1;
    const second = await walletOrders([ME], first.nextCursor!, w.ask);
    expect(second.orders.every((r) => !r.id.startsWith('dex-'))).toBe(true);
    const rest = await everyPage((c) => walletOrders([ME], c ?? second.nextCursor!, w.ask).then((p) => ({ rows: p.orders, next: p.nextCursor })));
    const all = [...first.orders, ...second.orders, ...rest.flat()];
    expect(new Set(ids(all)).size).toBe(180);
  });

  it('fails a page with nothing to show when the DEX does not answer, so the list waits', async () => {
    quoter.events.push(swapAt(0, 100, ME));
    quoter.fail = 3;
    await expect(walletOrders([ME], undefined, watcher([]).ask)).rejects.toThrow('quoter down');
  });

  it('leaves a list with no ICP wallet as the watcher pages it', async () => {
    const w = watcher(Array.from({ length: 70 }, (_, i) => order(`o${i}`, 900 - i)));
    const page = await walletOrders(['0x1111111111111111111111111111111111111111'], 'o49', w.ask);
    expect(ids(page.orders)[0]).toBe('o50');
    expect(page.nextCursor).toBeNull();
    expect(quoter.asked).toEqual([]);
  });
});

describe('the Scanner with the DEX', () => {
  it('merges everyone\'s swaps into the feed of all kinds and of swaps, never of stakes', async () => {
    quoter.events.push(swapAt(0, 50, ME), swapAt(1, 150, OTHER));
    const feed = async (c: string | undefined): Promise<ScannerPage> => ({ items: [order('o0', 100)], nextCursor: c ? null : null });
    const all = await scannerFeed(undefined, undefined, feed);
    expect(ids(all.items)).toEqual(['dex-1', 'o0', 'dex-0']);
    expect(all.nextCursor).toBeNull();
    expect(quoter.asked[0]).toMatchObject({ owner: undefined, kind: 'swap' });
    const stakes = await scannerFeed(undefined, 'stake', feed);
    expect(ids(stakes.items)).toEqual(['o0']);
  });

  it('searches a principal\'s orders and DEX swaps as one list', async () => {
    quoter.events.push(swapAt(0, 50, ME));
    const none = async (): Promise<SearchAnswer> => ({ q: ME, match: 'none', items: [], nextCursor: null });
    const found = await dexSearch(ME, undefined, none);
    expect([found.match, ids(found.items)]).toEqual(['wallet', ['dex-0']]);
    const wallet = async (): Promise<SearchAnswer> => ({ q: ME, match: 'wallet', items: [order('o0', 100)], nextCursor: null });
    const both = await dexSearch(ME, undefined, wallet);
    expect([both.match, ids(both.items)]).toEqual(['wallet', ['o0', 'dex-0']]);
  });
});

describe('a merged cursor', () => {
  it('is refused when the list did not write it', async () => {
    await expect(mergedPage('o49', async () => ({ rows: [], next: null }), [])).rejects.toMatchObject({ code: 'badCursor' });
  });
});
