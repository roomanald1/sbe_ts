import { defineConfig, mergeConfig } from 'vite';
import base from './vite.config';

export default mergeConfig(
  base,
  defineConfig({
    server: {
      host: '0.0.0.0',
      port: 5177,
      proxy: {
        '/api/ui': { target: 'http://127.0.0.1:11011', changeOrigin: true },
        '/__rsocket/feed': { target: 'ws://127.0.0.1:10101', ws: true },
        '/__rsocket/insights-rpc': { target: 'ws://127.0.0.1:10104', ws: true },
        '/__rsocket/insights-browser': {
          target: 'ws://127.0.0.1:10111',
          ws: true,
        },
        '/__rsocket/position': { target: 'ws://127.0.0.1:10105', ws: true },
        '/__rsocket/paper-exchange': {
          target: 'ws://127.0.0.1:10106',
          ws: true,
        },
        '/__rsocket/auto-trader': { target: 'ws://127.0.0.1:10009', ws: true },
        '/__rsocket/learning': { target: 'ws://127.0.0.1:10110', ws: true },
      },
    },
  }),
);
