import { Shell } from '@/components/layout/Shell';
import { PoolPage } from '@/features/dex/entry';

export default function Page() {
  return (
    <Shell tab="Pool">
      <PoolPage start="withdraw" />
    </Shell>
  );
}
