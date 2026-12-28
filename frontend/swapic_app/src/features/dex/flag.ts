// Whether this build has the DEX: config.dex names it (test and prod keep it null until the DEX launches). Pages read this
// before loading any DEX code, so a build without the DEX never fetches it.
import { config } from '@/config';

export const hasDex = (): boolean => config.dex !== null;
