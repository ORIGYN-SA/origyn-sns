// Whether this build has the DEX: config.dex names it (the test site keeps it null; preprod and prod name the DEX). Pages read this
// before loading any DEX code, so a build without the DEX never fetches it.
import { config } from '@/config';

export const hasDex = (): boolean => config.dex !== null;
