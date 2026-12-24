import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { after, before } from 'node:test';
import { createServer, type ViteDevServer } from 'vite';

let viteServer: ViteDevServer;
let qeprCandidateFamily: (id: string) => string;
let qeprJsonOrUnavailable: (value: unknown, label: string) => string;

before(async () => {
  viteServer = await createServer({
    configFile: './vite.config.ts',
    server: { middlewareMode: true },
    appType: 'custom',
  });
  const module = await viteServer.ssrLoadModule(
    '/src/views/QeprCandidateCatalogPanel.tsx',
  );
  qeprCandidateFamily =
    module.qeprCandidateFamily as typeof qeprCandidateFamily;
  qeprJsonOrUnavailable =
    module.qeprJsonOrUnavailable as typeof qeprJsonOrUnavailable;
});

after(async () => {
  await viteServer?.close();
});

describe('QEPR candidate inspector formatting', () => {
  it('maps all frozen candidate identity families without changing their IDs', () => {
    const cases = [
      ['DAY001', 'Daily explicit'],
      ['DE005', 'Dynamic exit'],
      ['MR004', 'Market regime'],
      ['MT007', 'Multitimeframe'],
      ['QEPR00270', 'Native QEPR'],
    ] as const;
    for (const [id, family] of cases) {
      assert.equal(qeprCandidateFamily(id), family);
    }
  });

  it('prints authoritative configuration objects as-is and labels missing fields unavailable', () => {
    const entry = {
      operator: 'rising_edge',
      conditions: { operator: 'component' },
    };
    assert.equal(
      qeprJsonOrUnavailable(entry, 'Entry rule'),
      JSON.stringify(entry, null, 2),
    );
    assert.equal(
      qeprJsonOrUnavailable(undefined, 'Stop-loss rule'),
      'Stop-loss rule unavailable in the executable candidate configuration.',
    );
  });
});
