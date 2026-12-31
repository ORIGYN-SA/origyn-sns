'use client';
// The Pool tab's DEX switch row (features/dex): a page drawn under it keeps to the window less that row at every height.
// Outside it (a build with no DEX) the page is exactly as before.
import * as React from 'react';

export const SwitchRowContext = React.createContext(false);

/** True for a page drawn under the Pool tab's DEX switch row. */
export const useUnderSwitchRow = (): boolean => React.useContext(SwitchRowContext);
