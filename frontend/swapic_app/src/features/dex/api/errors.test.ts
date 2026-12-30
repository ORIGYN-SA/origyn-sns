import { describe, expect, it } from 'vitest';
import { SignerError } from '@icp-sdk/signer';
import { CertifiedRejectErrorCode, HttpFetchErrorCode, RejectError, TimeoutWaitingForResponseErrorCode, TransportError } from '@icp-sdk/core/agent';
import { DexError, LOST_LINE, dexError, failureLine, isLostAnswer } from './errors';

const signer = (code: number) => new SignerError({ code, message: 'from the wallet' });
const sym = (ledger: string) => (ledger === 'ryjl3-tyaaa-aaaaa-aaaba-cai' ? 'ICP' : ledger);

describe('the line a failed step shows', () => {
  it("gives the DEX's own reason", () => {
    const e = dexError({ Rejected: { TooLittleReceived: null } }, sym);
    expect(e).toBeInstanceOf(DexError);
    expect(failureLine(e)).toBe('The price moved past your slippage, so nothing was swapped');
  });
  it('reads a wallet saying no by its code', () => {
    expect(failureLine(signer(3001))).toBe('You declined in your wallet');
  });
  it('never reads a lost answer as a no: it may have gone through', () => {
    expect(isLostAnswer(signer(4001))).toBe(true);
    expect(isLostAnswer(new TypeError('Failed to fetch'))).toBe(true);
    expect(isLostAnswer(TransportError.fromCode(new HttpFetchErrorCode(new Error('offline'))))).toBe(true);
    expect(isLostAnswer(TransportError.fromCode(new TimeoutWaitingForResponseErrorCode('took too long')))).toBe(true);
    expect(failureLine(signer(4001))).toBe(LOST_LINE);
  });
  it('does not take a canister reject that mentions "reject" for a wallet no', () => {
    const e = RejectError.fromCode(new CertifiedRejectErrorCode(new Uint8Array(32) as never, 5 as never, 'Canister rejected the message', undefined));
    expect(isLostAnswer(e)).toBe(false);
    expect(failureLine(e)).toBe('The DEX could not run this call');
  });
});
