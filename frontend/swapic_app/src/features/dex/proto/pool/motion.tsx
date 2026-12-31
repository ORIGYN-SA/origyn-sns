'use client';
// DEX prototype, pool part: the live motion, reused for the changes inside a page (no new kinds of motion):
//  - CardSwap: a card's part that changes (a tab's body, the wallet's steps) as MorphFrame changes a view: the old part
//    fades out whole, then the new one fades in (the calm view fade), and the height glides between them (the frame's
//    250 ms glide), so nothing under it jumps.
//  - Reveal: a part that opens or closes by height (openHeight, as the live cancelled line and token rows open).
//  - useStill: a page that is leaving keeps what it showed (a page fading out never changes under the fade).
//  - useSigning: the wallet steps of a review, each a real call (an approval, the DEX call), then the live hold.
import * as React from 'react';
import { AnimatePresence, animate, motion, useIsPresent, useMotionValue, type AnimationPlaybackControls } from 'motion/react';
import { Enter } from '@/components/motion/parts';
import type { StepView } from '@/components/orders/types';
import { cn } from '@/lib/cn';
import { DUR, MS, T, openHeight, useFirstRender, useReducedMotion, view as viewVariants } from '@/lib/motion';
import { eventOf, type Job, type Run } from '../../actions';
import { useDexCaller } from '../../api/caller';
import { useRefreshDex } from '../../live';
import type { IcpCaller } from '@/lib/icp';
import { useWalletMenu } from '@/lib/wallets/menu';
import { failureLine } from '../../api/errors';

const pause = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

/** A card's part that changes in place: `id` names what shows; a new id fades the old part out and the new one in while
 *  the height glides. Changes inside one id follow their content at once (as MorphFrame's views do). */
export function CardSwap({ id, children, className }: { id: string; children: React.ReactNode; className?: string }) {
  const inner = React.useRef<HTMLDivElement>(null);
  const height = useMotionValue<number | 'auto'>('auto');
  const [moving, setMoving] = React.useState(false);
  const pending = React.useRef(false);
  const running = React.useRef<AnimationPlaybackControls | null>(null);
  const reduced = useReducedMotion();
  const first = useFirstRender();
  const last = React.useRef(id);
  if (last.current !== id) {
    last.current = id;
    pending.current = true;
  }
  React.useLayoutEffect(() => {
    const el = inner.current;
    if (!el) return;
    const ro = new ResizeObserver(() => {
      const h = el.offsetHeight;
      if (pending.current || running.current) {
        pending.current = false;
        running.current?.stop();
        setMoving(true);
        running.current = animate(height, h, { ...T.big, duration: reduced ? 0 : DUR.big, onComplete: () => { running.current = null; setMoving(false); } });
      } else {
        height.set(h);
      }
    });
    ro.observe(el);
    return () => { ro.disconnect(); running.current?.stop(); };
  }, []); // eslint-disable-line react-hooks/exhaustive-deps
  // a change that keeps the height has nothing to glide
  React.useEffect(() => {
    const t = setTimeout(() => { pending.current = false; }, DUR.big * 1000);
    return () => clearTimeout(t);
  }, [id]);
  return (
    <motion.div style={{ height }} className={cn('relative w-full', moving && 'overflow-hidden', className)}>
      <div ref={inner} className="w-full">
        <AnimatePresence mode="popLayout" initial={false} custom>
          <Enter key={id} skip={first} custom variants={viewVariants} className="flex w-full flex-col">
            {children}
          </Enter>
        </AnimatePresence>
      </div>
    </motion.div>
  );
}

/** A part that opens from nothing and closes back (openHeight: height and opacity, the live cancelled line's motion). */
export function Reveal({ show, children, className }: { show: boolean; children: React.ReactNode; className?: string }) {
  const reduced = useReducedMotion();
  return (
    <AnimatePresence initial={false}>
      {show && (
        <motion.div
          className="overflow-hidden"
          initial={{ opacity: 0, height: 0 }}
          animate={{ opacity: 1, height: 'auto', transition: openHeight(true, reduced) }}
          exit={{ opacity: 0, height: 0, transition: openHeight(false, reduced) }}
        >
          <div className={className}>{children}</div>
        </motion.div>
      )}
    </AnimatePresence>
  );
}

/** What a page shows, kept as it was while the page fades out (the store may change under a leaving page). */
export function useStill<T>(value: T): T {
  const present = useIsPresent();
  const kept = React.useRef(value);
  if (present) kept.current = value;
  return kept.current;
}

export type StepState = StepView['state'];

/** The wallet steps of one review: `run(jobs, finish)` runs the jobs in order, each step showing "wait" while its job
 *  runs and "done" once it resolves; then it holds a moment for the last check to draw (the live review's hold) and
 *  calls finish. A job that throws marks its step "fail", shows the reason (`error`) and stops: the button can start
 *  again from the first step (an approval already given is simply given again). A page that closes stops the ticks;
 *  a call already sent still lands. */
export function useSigning() {
  const alive = React.useRef(true);
  const present = useIsPresent();
  const shown = React.useRef(present);
  shown.current = present;
  React.useEffect(() => {
    alive.current = true;
    return () => { alive.current = false; };
  }, []);
  const on = () => alive.current && shown.current;
  const [states, setStates] = React.useState<StepState[] | null>(null);
  const [phase, setPhase] = React.useState<'idle' | 'signing' | 'hold'>('idle');
  const [error, setError] = React.useState<string | null>(null);
  const busy = React.useRef(false);
  /** `failed` runs after a step fails (the DEX is read again: a lost answer may have gone through). */
  const run = async (jobs: Job[], finish: () => void | Promise<void>, failed?: () => void) => {
    if (busy.current) return;
    busy.current = true;
    setError(null);
    setPhase('signing');
    let s: StepState[] = jobs.map(() => 'todo');
    setStates(s);
    for (let i = 0; i < jobs.length; i++) {
      s = s.map((x, j) => (j === i ? 'wait' : x));
      setStates(s);
      try {
        await jobs[i]!();
      } catch (e) {
        busy.current = false;
        failed?.();
        if (!on()) return;
        s = s.map((x, j) => (j === i ? 'fail' : x));
        setStates(s);
        setError(failureLine(e));
        setPhase('idle');
        return;
      }
      if (!on()) return;
      s = s.map((x, j) => (j === i ? 'done' : x));
      setStates(s);
    }
    setPhase('hold');
    await pause(MS.hold);
    if (!on()) return;
    await finish();
    busy.current = false;
  };
  return { states, error, waiting: phase === 'signing', busy: phase !== 'idle', run };
}

/** A review's blue button on a DEX page: with no ICP wallet it opens the wallet menu on the ICP wallets; else `go(make,
 *  done)` builds the calls from what the page shows at the click, runs their steps, shows Done, and reads the DEX again
 *  (the quoter's copy once it has the new event). */
export function useDexButton() {
  const caller = useDexCaller();
  const refresh = useRefreshDex();
  const sign = useSigning();
  const go = (make: (c: IcpCaller) => Run, done: (r: Run) => void) => {
    if (!caller) {
      useWalletMenu.getState().openAt('icp');
      return;
    }
    const r = make(caller);
    void sign.run(
      r.jobs,
      () => {
        done(r);
        void refresh(eventOf(r));
      },
      () => void refresh(null),
    );
  };
  return { sign, connected: !!caller, go };
}
