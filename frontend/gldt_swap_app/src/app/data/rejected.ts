import type { QueryClient } from "@tanstack/react-query";

import { fetchExplorer, type ListParams, type Operation, type OperationKind, type Page } from "./api";

/** A call gldt_swap refused before anything moved: a GLDT to NFT swap or a transfer from the Internet
 * Computer by an account that had not approved the GLDT or did not hold it. gldt_swap still records
 * it, as failed; the app leaves it out. A swap whose fee was taken ("Token burn failed: …") and a
 * transfer whose burn may have run stay in, as failures. */
export const isRejected = (op: Operation): boolean => {
  if (op.status !== "failed") return false;
  const d = op.status_detail ?? "";
  switch (op.kind) {
    case "gldt_to_nft":
      // The fee is the swap's first transfer, so a refused fee moved nothing.
      return op.step === "burn_failed" && d.startsWith("Token transfer failed: Insufficient");
    case "icp_to_evm":
      // Only these two refusals prove nothing burned.
      return (
        op.icp_block_index === null &&
        d.startsWith("the ledger refused the burn:") &&
        (d.includes("sufficient allowance") || d.includes("enough funds"))
      );
    default:
      return false;
  }
};

const REJECTABLE: OperationKind[] = ["gldt_to_nft", "icp_to_evm"];

type Filters = Omit<ListParams, "offset" | "limit">;

/** Every rejected operation the filters match, newest first. Refused calls are few, so this is a page
 * or two of failed operations. */
const fetchRejected = async (f: Filters): Promise<Operation[]> => {
  const kind = (f.kind ?? REJECTABLE).filter((k) => REJECTABLE.includes(k));
  if (kind.length === 0 || (f.status !== undefined && f.status !== "failed")) return [];
  const out: Operation[] = [];
  for (let offset = 0; ; offset += 100) {
    const page = await fetchExplorer({ ...f, kind, status: "failed", offset, limit: 100 });
    out.push(...page.data.filter(isRejected));
    if (page.data.length < 100 || offset + 100 >= page.total_count) return out;
  }
};

const rejectedFor = (qc: QueryClient, f: Filters) =>
  qc.fetchQuery({ queryKey: ["explorer-rejected", f], queryFn: () => fetchRejected(f), staleTime: 10_000 });

/** `count` rows of the feed from `offset`, in requests of at most 100. The live feed gains rows at
 * the top between requests, so a later request can repeat rows the earlier one had: each is kept once. */
const fetchRange = async (f: Filters, offset: number, count: number): Promise<Page<Operation>> => {
  const first = await fetchExplorer({ ...f, offset, limit: Math.min(100, count) });
  const data = [...first.data];
  const seen = new Set(data.map((o) => o.id));
  let at = offset + first.data.length;
  while (data.length < count && at < first.total_count) {
    const next = await fetchExplorer({ ...f, offset: at, limit: Math.min(100, count - data.length) });
    if (next.data.length === 0) break;
    at += next.data.length;
    for (const o of next.data) {
      if (seen.has(o.id)) continue;
      seen.add(o.id);
      data.push(o);
    }
  }
  return { ...first, data };
};

/** A page of the explorer feed without the rejected operations. Its offset and total count only the
 * operations shown, so pages stay full. */
export const fetchShown = async (qc: QueryClient, p: ListParams): Promise<Page<Operation>> => {
  const { offset, limit, ...f } = p;
  const rejected = await rejectedFor(qc, f);
  if (rejected.length === 0) return fetchExplorer(p);
  const ids = new Set(rejected.map((r) => r.id));
  // k is how many rejected rows the feed has before the page. The feed is newest first, so a rejected
  // row comes before a window when it is not in it and is not older than the window's first row.
  // k settles in a pass or two; it can move at most once per rejected row.
  let k = 0;
  for (let pass = 0; ; pass++) {
    const win = await fetchRange(f, offset + k, limit + rejected.length - k);
    const total = Math.max(0, win.total_count - rejected.length);
    const top = win.data[0];
    if (!top) return { total_count: total, offset, limit, data: [] };
    const inWin = new Set(win.data.map((o) => o.id));
    const before = rejected.filter((r) => !inWin.has(r.id) && r.started_at >= top.started_at).length;
    if (before === k || pass >= rejected.length) {
      return { total_count: total, offset, limit, data: win.data.filter((o) => !ids.has(o.id)).slice(0, limit) };
    }
    k = before;
  }
};

/** How many operations the feed shows for these filters, without the rejected ones. */
export const countShown = async (qc: QueryClient, f: Filters): Promise<number> => {
  const [page, rejected] = await Promise.all([fetchExplorer({ ...f, offset: 0, limit: 1 }), rejectedFor(qc, f)]);
  return Math.max(0, page.total_count - rejected.length);
};
