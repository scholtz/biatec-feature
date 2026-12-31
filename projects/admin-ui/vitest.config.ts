import { defineConfig, mergeConfig } from 'vitest/config';
import vite from './vite.config.ts';

// Unit tests of the logic. The components and views are tested in a browser, in
// projects/e2e, which measures no coverage, so they are not in the report.
export default mergeConfig(vite, defineConfig({
  test: {
    include: ['tests/**/*.test.ts'],
    coverage: { include: ['src/**/*.ts'], reporter: ['text', 'lcovonly'], reportsDirectory: 'coverage', reportOnFailure: true },
  },
}));
