import { defineConfig } from 'astro/config';

export default defineConfig({
  site: 'https://y0c0ms.github.io',
  base: '/sesync',
  // src/version.ts reads ../sesync/Cargo.toml.
  vite: { server: { fs: { allow: ['..'] } } },
});
