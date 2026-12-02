// SPDX-License-Identifier: Apache-2.0
// Unit tests for the pure helpers in src/lib (the browser tests live in tests/
// and run with Playwright: `npm run test:e2e`).
import { defineConfig } from "vitest/config";

export default defineConfig({
  test: {
    include: ["unit/**/*.test.ts"],
    environment: "node",
    environmentOptions: { jsdom: { url: "http://localhost:4180/chat/" } },
  },
});
