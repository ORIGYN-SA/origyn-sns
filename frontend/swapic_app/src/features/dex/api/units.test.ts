import { describe, expect, it } from 'vitest';
import {
  MAX_TICK, MIN_TICK, baseIsToken0, lessBps, ledgerOrder, priceAtTick, priceOfSqrt, rawOf, sqrtPriceX96Of, tickOfPrice, ticksOf, whole, type Side,
} from './units';

const ICP: Side = { ledger: 'ryjl3-tyaaa-aaaaa-aaaba-cai', symbol: 'ICP', decimals: 8, priceUsd: 5 };
const CKUSDC: Side = { ledger: 'xevnm-gaaaa-aaaar-qafnq-cai', symbol: 'ckUSDC', decimals: 6, priceUsd: 1 };
const CKBTC: Side = { ledger: 'mxzaz-hqaaa-aaaar-qaada-cai', symbol: 'ckBTC', decimals: 8, priceUsd: 90_000 };
const close = (a: number, b: number, rel = 1e-9) => expect(Math.abs(a - b) / Math.abs(b)).toBeLessThan(rel);

describe('raw and whole amounts', () => {
  it('turns whole tokens into raw units, without binary noise', () => {
    expect(rawOf(1.5, 8)).toBe(150_000_000n);
    expect(rawOf(123.456789, 6)).toBe(123_456_789n);
    expect(rawOf(0.1, 18)).toBe(100_000_000_000_000_000n);
    expect(rawOf(0.000000001, 8)).toBe(0n);
    expect(rawOf(1e-7, 8)).toBe(10n);
    expect(rawOf(2.5e21, 8)).toBe(250_000_000_000_000_000_000_000_000_000n);
  });
  it('gives zero for nothing, a negative or a non-number', () => {
    expect(rawOf(0, 8)).toBe(0n);
    expect(rawOf(-1, 8)).toBe(0n);
    expect(rawOf(Number.NaN, 8)).toBe(0n);
    expect(rawOf(Number.POSITIVE_INFINITY, 8)).toBe(0n);
  });
  it('draws raw units as whole tokens', () => {
    expect(whole(150_000_000n, 8)).toBe(1.5);
    expect(whole('2500000', 6)).toBe(2.5);
  });
  it('takes basis points off, rounded down', () => {
    expect(lessBps(10_000n, 50)).toBe(9_950n);
    expect(lessBps(1n, 50)).toBe(0n);
  });
});

describe("the DEX's pool key order", () => {
  it('sorts the ICP ledger before ckUSDC (same length: by bytes)', () => {
    expect(ledgerOrder(ICP.ledger, CKUSDC.ledger)).toBeLessThan(0);
    expect(ledgerOrder(CKUSDC.ledger, ICP.ledger)).toBeGreaterThan(0);
    expect(ledgerOrder(ICP.ledger, ICP.ledger)).toBe(0);
  });
  it('sorts a shorter principal first, whatever its bytes', () => {
    // a self-authenticating principal is 29 bytes, a canister id 10
    const user = 'srtr4-p3c7h-2q7pe-77vvo-ueyhn-crtfp-z3e73-7v2n4-uxdn3-ey767-pqe';
    expect(ledgerOrder(CKUSDC.ledger, user)).toBeLessThan(0);
    expect(ledgerOrder('aaaaa-aa', ICP.ledger)).toBeLessThan(0);
  });
});

describe('which token is the base on screen', () => {
  it('always quotes in the stable coin', () => {
    expect(baseIsToken0(ICP, CKUSDC)).toBe(true);
    expect(baseIsToken0(CKUSDC, ICP)).toBe(false);
  });
  it('else takes the token worth more per unit as the base', () => {
    expect(baseIsToken0(ICP, CKBTC)).toBe(false);
    expect(baseIsToken0(CKBTC, ICP)).toBe(true);
  });
  it('takes token0 when a price is unknown', () => {
    expect(baseIsToken0({ ...ICP, priceUsd: null }, CKBTC)).toBe(true);
  });
});

describe('prices and ticks', () => {
  it('reads a tick back as the price it came from (base token0)', () => {
    const t = tickOfPrice(5, ICP, CKUSDC, true);
    close(priceAtTick(t, ICP, CKUSDC, true), 5);
    // 5 ckUSDC per ICP is 0.05 raw units of token1 per raw unit of token0
    close(Math.exp(t * Math.log(1.0001)), 0.05);
  });
  it('reads a tick back as the price it came from (base token1)', () => {
    const t = tickOfPrice(5, CKUSDC, ICP, false);
    close(priceAtTick(t, CKUSDC, ICP, false), 5);
  });
  it('reads a start price back from its square root price', () => {
    close(priceOfSqrt(sqrtPriceX96Of(5, ICP, CKUSDC, true), ICP, CKUSDC, true), 5);
    close(priceOfSqrt(sqrtPriceX96Of(90_000, CKBTC, CKUSDC, true), CKBTC, CKUSDC, true), 90_000);
    close(priceOfSqrt(sqrtPriceX96Of(18_000, ICP, CKBTC, false), ICP, CKBTC, false), 18_000);
  });
  it('gives the square root price as a whole number of 2^-96 units', () => {
    // 1:1 at equal decimals is exactly 2^96
    const a: Side = { ledger: 'a', symbol: 'A', decimals: 8, priceUsd: null };
    expect(sqrtPriceX96Of(1, a, a, true)).toBe(2n ** 96n);
  });
});

describe('the ticks of a range', () => {
  it('takes the widest usable ticks for full range', () => {
    expect(ticksOf({ lower: 0, upper: Infinity, fullRange: true }, 60, ICP, CKUSDC, true)).toEqual([-887_220, 887_220]);
    expect(ticksOf({ lower: 0, upper: Infinity, fullRange: true }, 1, ICP, CKUSDC, true)).toEqual([MIN_TICK, MAX_TICK]);
  });
  it('snaps both ends to the spacing, lower first', () => {
    const [l, u] = ticksOf({ lower: 4, upper: 6, fullRange: false }, 60, ICP, CKUSDC, true);
    expect(Math.abs(l % 60)).toBe(0);
    expect(Math.abs(u % 60)).toBe(0);
    expect(l).toBeLessThan(u);
    close(priceAtTick(l, ICP, CKUSDC, true), 4, 0.01);
    close(priceAtTick(u, ICP, CKUSDC, true), 6, 0.01);
  });
  it('flips the ends when the base is token1 (a higher price is a lower tick)', () => {
    const [l, u] = ticksOf({ lower: 4, upper: 6, fullRange: false }, 60, CKUSDC, ICP, false);
    expect(l).toBeLessThan(u);
    close(priceAtTick(l, CKUSDC, ICP, false), 6, 0.01);
    close(priceAtTick(u, CKUSDC, ICP, false), 4, 0.01);
  });
  it('keeps a range at least one spacing wide', () => {
    const [l, u] = ticksOf({ lower: 5, upper: 5.0001, fullRange: false }, 60, ICP, CKUSDC, true);
    expect(u - l).toBe(60);
  });
});
