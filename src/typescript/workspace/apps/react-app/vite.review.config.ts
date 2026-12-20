import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
import { nodePolyfills } from 'vite-plugin-node-polyfills';

const serviceProxy = Object.fromEntries(
  [
    ['/__rsocket/feed', 10101],
    ['/__rsocket/insights-rpc', 10104],
    ['/__rsocket/insights-browser', 10111],
    ['/__rsocket/position', 10105],
    ['/__rsocket/paper-exchange', 10106],
    ['/__rsocket/auto-trader', 10009],
    ['/__rsocket/learning', 10110],
  ].map(([path, port]) => [
    path,
    { target: `ws://127.0.0.1:${port}`, ws: true },
  ]),
);

export default defineConfig({
  plugins: [react(), nodePolyfills({ globals: { Buffer: true } })],
  define: { global: {} },
  server: {
    host: '0.0.0.0',
    port: 5177,
    strictPort: true,
    proxy: {
      '/api/ui': { target: 'http://localhost:11011' },
      ...serviceProxy,
    },
  },
});
