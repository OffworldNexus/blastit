// A plain Vite config: its presence beside the entry is what selects Vite mode in `dev`.
// The plugin refuses a change to `lib/hot.js` whose text carries the marker, so the HMR
// leg can check that a change its plugin throws on leaves the view serving.
import { readFileSync } from 'node:fs';

export default {
  plugins: [
    {
      name: 'blastit-fixture-refuses-a-change',
      watchChange(id) {
        if (id.endsWith('lib/hot.js') && readFileSync(id, 'utf8').includes('throw-on-watch')) {
          throw new Error('the fixture plugin refuses this change');
        }
      },
    },
  ],
};
