import { defineConfig } from '@playwright/test';

const desktop = { viewport: { width: 1440, height: 900 } };
const phone = { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true };

export default defineConfig({
  testDir: './e2e',
  workers: 1,
  timeout: 120_000,
  expect: { timeout: 15_000 },
  use: { screenshot: 'only-on-failure', trace: 'retain-on-failure', actionTimeout: 12_000 },
  projects: [
    { name: 'Chromium desktop', use: { browserName: 'chromium', ...desktop } },
    { name: 'WebKit phone', use: { browserName: 'webkit', ...phone } },
    { name: 'Chromium phone', use: { browserName: 'chromium', ...phone } },
    { name: 'WebKit desktop', use: { browserName: 'webkit', ...desktop } },
  ],
});
