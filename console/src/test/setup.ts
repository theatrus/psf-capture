import '@testing-library/jest-dom/vitest';
import { cleanup } from '@testing-library/react';
import { afterEach, vi } from 'vitest';

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

// jsdom has none. Chromium's returns a promise, so an effect must not pass
// it on to React as its cleanup.
Element.prototype.scrollIntoView = () => Promise.resolve() as never;
