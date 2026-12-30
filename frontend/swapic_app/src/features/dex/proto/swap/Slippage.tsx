'use client';
// DEX prototype, swap part: direction A's slippage chip in the Swap header and the settings it opens (slippage: Auto, the
// presets or typed; the deadline), in the live popover (the Receive at menu's: it fades and grows in under the chip, and
// closes on a click outside or Escape).
import * as React from 'react';
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover';
import { cn } from '@/lib/cn';
import { tw } from '@/lib/motion';
import { CustomField, DeadlineField, GearIcon, SlipPresets, type Slippage } from '../../trade/parts';
import { slippageText } from '../../trade/fixtures';

export function SlippageMenu({ slip }: { slip: Slippage }) {
  const [open, setOpen] = React.useState(false);
  const text = slippageText(slip.bps, slip.auto);
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger
        aria-label={`Slippage: ${text}`}
        className={cn(
          'flex h-8 select-none items-center gap-1.5 whitespace-nowrap rounded-full pl-3 pr-2 text-xs font-medium text-secondary hover:bg-white/10 hover:text-white',
          open ? 'bg-white/10 text-white' : 'bg-white/[0.06]',
          tw.quick,
          tw.press,
        )}
      >
        <span>Slippage</span>
        <span className="text-white">{text}</span>
        <GearIcon size={16} className={cn('shrink-0 transition-transform', tw.panel, open && 'rotate-90')} />
      </PopoverTrigger>
      <PopoverContent
        align="end"
        sideOffset={12}
        collisionPadding={16}
        className="flex w-[320px] max-w-[calc(100vw-32px)] flex-col gap-y-4 text-white"
        onOpenAutoFocus={(e) => e.preventDefault()}
      >
        <div className="flex flex-col gap-y-3">
          <div className="flex items-center justify-between gap-3 text-sm">
            <span className="font-medium">Slippage</span>
            <span className="text-secondary">{text}</span>
          </div>
          <SlipPresets id="dex-slip-presets" slip={slip} />
          <CustomField slip={slip} />
        </div>
        <div className="flex items-center justify-between gap-3 border-t border-line pt-4">
          <span className="text-sm font-medium">Deadline</span>
          <DeadlineField slip={slip} className="w-[128px]" />
        </div>
      </PopoverContent>
    </Popover>
  );
}
