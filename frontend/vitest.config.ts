import { defineConfig } from "vitest/config";

/**
 * Unit tests for the harness's pure helpers, kept apart from `playwright.config.ts`, whose
 * suite needs the whole stack up.
 */
export default defineConfig({
  test: {
    // Only `*.test.ts` matches, so the Playwright specs beside them are not picked up.
    include: ["tests/**/*.test.ts"],
    environment: "node",
  },
});
