import { vi } from 'vitest';
import type { FrameAnalysis, FrameStats, FrameSolve, PlateSolution, DeviceSummary, FrameSummary, JournalEntry } from '../api/types';

/** An EventSource the test drives. */
export class FakeEventSource extends EventTarget {
  static readonly CONNECTING = 0;
  static readonly OPEN = 1;
  static readonly CLOSED = 2;
  static all: FakeEventSource[] = [];
  static get last() {
    return FakeEventSource.all[FakeEventSource.all.length - 1];
  }

  readyState = FakeEventSource.CONNECTING;
  onopen: (() => void) | null = null;
  onerror: (() => void) | null = null;
  onmessage: ((message: { data: string; lastEventId: string }) => void) | null = null;
  readonly url: string;

  constructor(url: string) {
    super();
    this.url = url;
    FakeEventSource.all.push(this);
  }

  open() {
    this.readyState = FakeEventSource.OPEN;
    this.onopen?.();
  }

  send(event: { version: number; [key: string]: unknown }, run = 'a1') {
    this.onmessage?.({ data: JSON.stringify(event), lastEventId: `${run}-${event.version}` });
  }

  fail(readyState: number) {
    this.readyState = readyState;
    this.onerror?.();
  }

  close() {
    this.readyState = FakeEventSource.CLOSED;
  }
}

export function stubEventSource() {
  FakeEventSource.all = [];
  vi.stubGlobal('EventSource', FakeEventSource);
}

/** Answers every request with `data` in the daemon's envelope. */
export function stubFetch(data: unknown) {
  const fetch = vi.fn((url: string, init?: RequestInit) => {
    void url;
    void init;
    return Promise.resolve({ json: () => Promise.resolve({ success: true, data, error: null }) });
  });
  vi.stubGlobal('fetch', fetch);
  return fetch;
}

export const frame = (sequence: number, change: Partial<FrameSummary> = {}): FrameSummary => ({
  sequence,
  width: 640,
  height: 480,
  exposure_seconds: 2,
  started_at_ms: 1_700_000_000_000,
  image_type: 'light',
  mount_moved: false,
  guide_lost: false,
  file: null,
  ...change,
});

export const analysis = (sequence: number, change: Partial<FrameStats> = {}): FrameAnalysis => ({
  result: 'done',
  sequence,
  stats: {
    mean_adu: 610.4,
    max_adu: 40_000,
    background_adu: 602.2,
    noise_adu: 8.13,
    star_count: 1,
    star_profile: 'standard',
    saturated_count: 0,
    hfr: { median: 1.75, spread: 0, stars: 1 },
    stars: [{ x: 100, y: 50, hfr: 1.75, snr: 40, saturated: false }],
    ...change,
  },
});

export const solve = (sequence: number, change: Partial<PlateSolution> = {}): FrameSolve => ({
  result: 'solved',
  sequence,
  solution: {
    ra_hours: 5.5881,
    dec_degrees: -5.3911,
    scale_arcsec: 1.5,
    rotation_degrees: 180.52,
    mirrored: false,
    matched_stars: 212,
    rms_arcsec: 0.6,
    mount_offset_arcsec: 185,
    ...change,
  },
});

/** A camera whose newest frame has been measured, unless told otherwise. */
export const camera = (
  last_frame: FrameSummary | null,
  id = 'guide',
  last_analysis: FrameAnalysis | null = last_frame && analysis(last_frame.sequence),
  last_solve: FrameSolve | null = null,
): DeviceSummary => ({
  id,
  class: 'camera',
  name: `Camera ${id}`,
  backend: 'simulator',
  connection: { state: 'connected' },
  running: null,
  state: {
    class: 'camera',
    modes: { bins: [1], readout_modes: [0], region: null },
    model: null,
    gain: null,
    offset: null,
    temperature_c: null,
    cooler: null,
    width: 640,
    height: 480,
    last_frame,
    last_analysis,
    last_solve,
  },
  age_ms: 0,
  held_by: null,
  looks_through: [],
});

export const entry = (seq: number): JournalEntry => ({
  seq,
  at_ms: 1_700_000_000_000 + seq,
  device: null,
  record: { kind: 'stopping' },
});
