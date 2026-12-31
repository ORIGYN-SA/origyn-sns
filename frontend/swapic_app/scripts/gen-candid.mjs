// Regenerates the canister bindings from tools/candid (dfx 0.29.2 generate; checked 2026-10-28 to write agent-js
// compatible .did.js and .did.d.ts): swapic.did (the Swapic canister) into src/lib/icp/declarations, and swapic_dex.did
// (the Swapic DEX, copied from origyn-sns backend/canisters/swapic_dex/api/can.did) into src/features/dex/api/declarations.
// Re-copy a did from its canister repo and run this after every interface change (the ICRC-21 upgrade included).
// dfx still writes `@dfinity/*` type imports; the app uses @icp-sdk/core, so they are rewritten here
// (docs: plans/2026-10-29-app-stack-upgrade.md). The .did.js imports nothing.
import { execFileSync } from 'node:child_process';
import { readFileSync, rmSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('..', import.meta.url));
const IMPORTS = {
  "from '@dfinity/principal'": "from '@icp-sdk/core/principal'",
  "from '@dfinity/agent'": "from '@icp-sdk/core/agent'",
  "from '@dfinity/candid'": "from '@icp-sdk/core/candid'",
};
const TARGETS = { swapic: 'src/lib/icp/declarations', swapic_dex: 'src/features/dex/api/declarations' };

for (const [name, dir] of Object.entries(TARGETS)) {
  execFileSync('dfx', ['+0.29.2', 'generate', name], { cwd: `${root}tools/candid`, stdio: 'inherit', env: { ...process.env, DFX_TELEMETRY: 'off' } });
  for (const f of [`${name}.did.js`, `${name}.did.d.ts`]) {
    let text = readFileSync(`${root}tools/candid/out/${name}/${f}`, 'utf8');
    for (const [from, to] of Object.entries(IMPORTS)) text = text.split(from).join(to);
    if (/@dfinity\//.test(text)) throw new Error(`${f} still imports @dfinity: add the path to IMPORTS`);
    writeFileSync(`${root}${dir}/${f}`, text);
  }
}
rmSync(`${root}tools/candid/out`, { recursive: true, force: true });
console.log(`candid bindings written to ${Object.values(TARGETS).join(' and ')}`);
