import { beforeEach, describe, expect, it, vi } from 'vitest';

// a DEX whose SNS set its pages to 2 rows: it cuts every page to 2 without a word
const dex = vi.hoisted(() => ({
  maxPage: 2, positions: Array.from({ length: 5 }, (_, i) => BigInt(i + 1)), asked: [] as number[], configFails: 0, configAsked: 0,
}));
vi.mock('./agents', () => ({ dexConfig: () => ({ canisterId: 'aaaaa-aa', host: 'http://localhost', apiBase: '', local: false }), dexReader: async () => ({}) }));
vi.mock('@icp-sdk/core/agent', () => ({
  Actor: {
    createActor: () => ({
      get_config: async () => {
        dex.configAsked += 1;
        if (dex.configFails > 0) {
          dex.configFails -= 1;
          throw new Error('replica error');
        }
        return { limits: { max_page_size: dex.maxPage } };
      },
      get_positions: async (a: { start_after: [] | [bigint]; limit: [] | [number] }) => {
        dex.asked.push(a.limit[0] ?? 100);
        const limit = Math.min(a.limit[0] ?? 100, dex.maxPage);
        const after = a.start_after[0] ?? 0n;
        return dex.positions.filter((id) => id > after).slice(0, limit).map((position_id) => ({ position_id }));
      },
    }),
  },
}));

/** The module afresh: it asks the DEX's page size once and keeps it. */
async function canister() {
  vi.resetModules();
  return import('./canister');
}

beforeEach(() => {
  dex.asked = [];
  dex.configFails = 0;
  dex.configAsked = 0;
});

describe('a read of the DEX canister', () => {
  it('reads every page when the DEX cuts its pages shorter than the app asks', async () => {
    const { getPositions } = await canister();
    const all = await getPositions('aaaaa-aa');
    expect(all.map((p) => p.position_id)).toEqual(dex.positions);
    expect(dex.asked).toEqual([2, 2, 2]);
  });

  it('reads on to an empty page when the DEX does not say its page size, and asks it again on the next read', async () => {
    const { getPositions } = await canister();
    dex.configFails = 1;
    const all = await getPositions('aaaaa-aa');
    expect(all.map((p) => p.position_id)).toEqual(dex.positions);
    expect(dex.asked).toEqual([100, 100, 100, 100]);
    dex.asked = [];
    await getPositions('aaaaa-aa');
    expect(dex.configAsked).toBe(2);
    expect(dex.asked).toEqual([2, 2, 2]);
  });
});
