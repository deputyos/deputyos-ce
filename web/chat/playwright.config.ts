// SPDX-License-Identifier: Apache-2.0
import { defineConfig, devices } from "@playwright/test";

// Builds the app and serves it with the mock API (mock/api.ts) on its own port.
export default defineConfig({
  testDir: "tests",
  timeout: 45_000,
  expect: { timeout: 10_000 },
  fullyParallel: true,
  reporter: [["list"]],
  use: {
    ...devices["Desktop Chrome"],
    baseURL: "http://localhost:4180",
    viewport: { width: 1280, height: 820 },
    locale: "en-US",
    colorScheme: "light",
  },
  webServer: {
    command: "npm run build && npm run preview",
    url: "http://localhost:4180/chat/",
    reuseExistingServer: !process.env.CI,
    timeout: 240_000,
  },
});
