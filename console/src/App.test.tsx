import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import jsQR from 'jsqr';
import { MemoryRouter } from 'react-router-dom';
import { beforeEach, describe, expect, it, onTestFinished, vi } from 'vitest';
import App from './App';
import { RigStore } from './api/rig';
import type { AutofocusRun, AutofocusTriggers, Centering, DeviceSummary, DirectorSettings, DirectorState, ExposureRun, Guiding, GuideStep, PlanStage, SafetySourceState, SafetyState, Session, Setup, SetupState, Target } from './api/types';
import { RigContext } from './hooks/useRig';
import { analysis, camera, FakeEventSource, frame, stubEventSource, stubFetch, solve } from './test/fakes';

const focuser: DeviceSummary = {
  id: 'focuser',
  class: 'focuser',
  name: 'EAF',
  backend: 'regain',
  connection: { state: 'connected' },
  running: null,
  state: {
    class: 'focuser',
    position: 5000,
    max_position: 10_000,
    moving: false,
    temperature_c: null,
    last_direction: null,
    approach: 'outward',
    overshoot: 100,
    uncompensated: false,
  },
  age_ms: 0,
  held_by: null,
  looks_through: [],
};

const focusRun = (stage: AutofocusRun['stage']): AutofocusRun => ({
  request: { camera: 'main', seconds: 3, step: 50, side: 4, save: true },
  focuser: 'focuser',
  started_at_ms: 1_700_000_000_000,
  stage,
  start_position: 5000,
  start_hfr: null,
  temperature_c: null,
  filter: 'L',
  points: [],
  curve: null,
  folder: null,
  not_saved: null,
  reason: null,
});

let version = 0;
const send = (event: Record<string, unknown>) =>
  act(() => FakeEventSource.last.send({ version: ++version, ...event }));

function open(
  path: string,
  devices: DeviceSummary[],
  autofocus: AutofocusRun | null = null,
  triggers: AutofocusTriggers[] = [],
  exposure_runs: ExposureRun[] = [],
  centering: Centering | null = null,
  guiding: Guiding | null = null,
) {
  const store = new RigStore();
  onTestFinished(store.start());
  render(
    <RigContext value={store}>
      <MemoryRouter initialEntries={[path]}>
        <App />
      </MemoryRouter>
    </RigContext>,
  );
  act(() => FakeEventSource.last.open());
  send({ type: 'snapshot', devices, autofocus, triggers, exposure_runs, centering, guiding });
}

/** Gives a picture its size and says it has loaded. */
function load(image: Element, width: number, height: number) {
  Object.defineProperty(image, 'naturalWidth', { value: width, configurable: true });
  Object.defineProperty(image, 'naturalHeight', { value: height, configurable: true });
  fireEvent.load(image);
}
const probe = () => document.querySelector('.frame-probe')!;
const picture = () => screen.queryByRole('img', { name: /^Frame/ });

/** A daemon with accounts: answers `/session` by itself and the rest with
 *  an empty list. */
function stubDaemon(session: Session, signIn?: { success: boolean; [key: string]: unknown }) {
  const fetch = vi.fn((url: string, init?: RequestInit) => {
    const own = url === 'api/v1/session';
    const answer = own && init?.method === 'POST' && signIn;
    const data = own ? (init?.method === 'DELETE' ? null : session) : [];
    return Promise.resolve({ json: () => Promise.resolve(answer || { success: true, data, error: null }) });
  });
  vi.stubGlobal('fetch', fetch);
  return fetch;
}
/** Reads a QR code off the page as a phone's camera would. */
function scan(svg: Element) {
  const size = Number(svg.getAttribute('viewBox')!.split(' ')[2]);
  const scale = 4;
  const side = size * scale;
  const pixels = new Uint8ClampedArray(side * side * 4).fill(255);
  const dark = svg.querySelectorAll('path')[1].getAttribute('d')!;
  // each run of dark modules: M x y, then its length or its end
  for (const [, x, y, h] of dark.matchAll(/M\s*(\d+)[ ,]+(\d+)\s*h(\d+)/g)) {
    for (let row = Number(y) * scale; row < (Number(y) + 1) * scale; row++) {
      for (let column = Number(x) * scale; column < (Number(x) + Number(h)) * scale; column++) {
        pixels.fill(0, (row * side + column) * 4, (row * side + column) * 4 + 3);
      }
    }
  }
  return jsQR(pixels, side, side)?.data;
}
const SIGNED_OUT: Session = { accounts: true, name: null, role: null };

const weather = (change: Partial<SafetySourceState> = {}): SafetySourceState => ({
  name: 'Weather',
  kind: 'monitor',
  response: 'park',
  enabled: true,
  closes: false,
  drill: false,
  phase: 'safe',
  permits: true,
  reason: 'It says it is safe',
  reading: { safe: true, roof: null },
  answered_at_ms: 1_700_000_000_000,
  safe_at_ms: 1_700_000_000_000,
  failed_checks: 0,
  unsafe_readings: 0,
  safe_readings: 3,
  overridden_until_ms: null,
  ...change,
});
const safety = (verdict: SafetyState['verdict'], sources: SafetySourceState[] = []): SafetyState => ({
  verdict,
  sources,
  blocked: null,
  acting: false,
  step: null,
  trouble: null,
});

describe('the console', () => {
  beforeEach(() => {
    version = 0;
    stubEventSource();
  });

  it('sends a device its command and shows why one failed', async () => {
    const fetch = stubFetch([]);
    open('/devices', [camera(null), focuser]);
    const card = within(await screen.findByRole('article', { name: 'EAF' }));
    await userEvent.click(card.getByRole('button', { name: '+100' }));
    expect(fetch).toHaveBeenLastCalledWith(
      'api/v1/devices/focuser/commands',
      expect.objectContaining({ body: '{"command":"move_focuser","position":5100}' }),
    );

    fetch.mockResolvedValue({
      json: () => Promise.resolve({ success: false, data: null, error: 'Motor stalled', code: 'rejected' } as never),
    });
    await userEvent.type(card.getByLabelText('Position'), '5500');
    await userEvent.click(card.getByRole('button', { name: 'Move' }));
    expect(card.getByRole('alert')).toHaveTextContent('Motor stalled');
  });

  it('starts autofocus with the last run’s settings and draws the run as it comes', async () => {
    const fetch = stubFetch([]);
    const main = { ...camera(null, 'main'), looks_through: ['mount', 'focuser'] };
    open('/focus', [camera(null), main, focuser], focusRun({ stage: 'cancelled', position: 5000 }));
    expect(await screen.findByText('Cancelled. Position 5000.')).toBeInTheDocument();
    expect(screen.queryByLabelText('Camera')).toBeNull(); // only one has a focuser
    await userEvent.click(screen.getByRole('button', { name: 'Autofocus' }));
    expect(fetch).toHaveBeenLastCalledWith(
      'api/v1/autofocus',
      expect.objectContaining({ body: '{"camera":"main","seconds":3,"step":50,"side":4,"save":true}' }),
    );
    await userEvent.click(screen.getByLabelText('Save frames'));
    await userEvent.click(screen.getByRole('button', { name: 'Autofocus' }));
    expect(fetch).toHaveBeenLastCalledWith(
      'api/v1/autofocus',
      expect.objectContaining({ body: expect.stringContaining('"save":false') as string }),
    );

    const point = (position: number, median: number, left_out: 'far' | null = null) => ({
      position,
      hfr: { median, spread: 0.1, stars: 20 },
      problem: null,
      left_out,
    });
    const points = [
      point(4900, 3.1),
      point(4950, 2.2),
      { position: 5000, hfr: null, problem: 'There were no stars', left_out: null },
      point(5050, 3.2, 'far'),
    ];
    send({ type: 'autofocus', run: { ...focusRun({ stage: 'measuring', position: 5050 }), points } });
    expect(screen.getByText('Measuring at 5050')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Autofocus' })).toBeNull();
    await userEvent.click(screen.getByRole('button', { name: 'Cancel & return' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/autofocus/cancel', expect.objectContaining({ method: 'POST' }));

    const chart = screen.getByRole('img', { name: /3 focuser positions/ });
    expect(chart.querySelectorAll('circle')).toHaveLength(3);
    expect(chart.querySelectorAll('.left-out')).toHaveLength(1);
    chart.focus();
    await userEvent.keyboard('{ArrowRight}{ArrowRight}');
    expect(screen.getByText('2.20 px')).toBeInTheDocument();
    expect(screen.getByRole('cell', { name: 'There were no stars', hidden: true })).toBeInTheDocument();

    const curve = {
      position: 4961.4,
      hfr: 2.1,
      position_error: 1.24,
      r_squared: 0.991,
      stability: 1,
      line: [
        [4900, 3.1],
        [5050, 3.2],
      ],
    };
    send({
      type: 'autofocus',
      run: {
        ...focusRun({ stage: 'focused', position: 4961, hfr: 2.08 }),
        points,
        curve,
        folder: '2026-12-21/FOCUS/2026-12-21_23-14-55_main',
        not_saved: 'The disk is full',
      },
    });
    expect(screen.getByText(/2026-12-21_23-14-55_main/)).toBeInTheDocument();
    expect(screen.getByText(/The disk is full\./)).toBeInTheDocument();
    expect(screen.getByText('Focused at 4961 · HFR 2.08 px')).toBeInTheDocument();
    expect(screen.getByText('4961 ± 1.2')).toBeInTheDocument();
    expect(screen.getByText('Best focus 4,961')).toBeInTheDocument();
  });

  it('measures filter pairs, reviews scatter and manages the shared offset policy', async () => {
    const fetch = stubFetch([]);
    const main = { ...camera(null, 'main'), looks_through: ['wheel', 'focuser'] };
    const wheel: DeviceSummary = {
      ...focuser, id: 'wheel', class: 'filter_wheel',
      state: { class: 'filter_wheel', slots: ['L', 'Ha', 'OIII'], current: 2, moving: false },
    };
    open('/focus', [main, focuser, wheel]);
    await userEvent.click(await screen.findByText('Filter offsets'));
    await userEvent.selectOptions(screen.getByLabelText('Pairs'), '3');
    await userEvent.click(screen.getByRole('button', { name: 'Measure' }));
    const request = { camera: 'main', seconds: 2, step: 100, side: 4, save: true };
    expect(fetch).toHaveBeenLastCalledWith('api/v1/autofocus/offsets',
      expect.objectContaining({ body: JSON.stringify({ action: 'measure', request, reference: 0, slot: 1, pairs: 3 }) }));
    const offset = { mode: 'measure', reference: 'L', filter: 'Ha', pair: 3, pairs: 3, through: 'Ha' };
    send({ type: 'autofocus', run: { ...focusRun({ stage: 'switching', filter: 'Ha' }), offset } });
    expect(screen.getByText('Switching to Ha')).toBeVisible();
    expect(screen.getByText('L → Ha · Pair 3/3 · Ha')).toBeVisible();
    const update = (enabled: boolean) => send({ type: 'journal', entry: {
      seq: 10 + Number(enabled), at_ms: 1_700_000_000_000, device: null,
      record: { kind: 'filter_offsets_set', profiles: [{
        request, wheel: 'wheel', focuser: 'focuser', slots: wheel.state?.class === 'filter_wheel' && wheel.state.slots,
        enabled, reference: 0, estimates: [{ slot: 1, steps: 122, scatter: 2.4, samples: [{}, {}, {}] }],
      }] },
    } });
    update(false);
    send({ type: 'autofocus', run: { ...focusRun({ stage: 'measured', steps: 122, scatter: 2.4 }), offset } });
    await userEvent.click(screen.getByText('Filter offsets · Off'));
    expect(screen.getByText('122')).toBeVisible();
    expect(screen.getByText('2.4')).toBeVisible();
    expect(screen.getByLabelText('Reference')).toBeDisabled();
    expect(screen.getByLabelText('Filter')).toHaveValue('2');
    await userEvent.click(screen.getByRole('button', { name: 'Use offsets' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/autofocus/offsets',
      expect.objectContaining({ body: '{"action":"enable","camera":"main","enabled":true}' }));
    update(true);
    expect(screen.getByText('Filter offsets · On')).toBeVisible();
    await userEvent.click(screen.getByRole('button', { name: 'Clear' }));
    await userEvent.click(screen.getByRole('button', { name: 'Clear offsets' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/autofocus/offsets',
      expect.objectContaining({ body: '{"action":"clear","camera":"main"}' }));
  });

  it('requires a signed rate, travel limit and driver check for temperature moves', async () => {
    const fetch = stubFetch([]);
    const main = { ...camera(null, 'main'), looks_through: ['focuser'] };
    if (focuser.state?.class !== 'focuser') throw new Error('Missing focuser');
    open('/focus', [main, { ...focuser, state: { ...focuser.state, temperature_c: 12 } }]);
    const form = within(await screen.findByRole('form', { name: 'Refocus triggers' }));
    const save = form.getByRole('button', { name: 'Save' });
    await userEvent.click(form.getByLabelText('Temp moves'));
    expect(save).toBeDisabled();
    fireEvent.change(form.getByLabelText('Steps per degree'), { target: { value: '-15.5' } });
    await userEvent.type(form.getByLabelText('Move limit'), '250');
    await userEvent.click(form.getByLabelText('Use reference'));
    expect(save).toBeDisabled();
    await userEvent.click(form.getByLabelText('Driver off'));
    expect(save).toBeEnabled();
    await userEvent.click(save);
    expect(fetch).toHaveBeenLastCalledWith('api/v1/autofocus/triggers',
      expect.objectContaining({ body: expect.stringContaining('"thermal":{"steps_per_c":-15.5,"max_steps":250,"use_reference":true,"driver_off":true}') }));
  });

  it('sets when autofocus starts by itself, and says why it did', async () => {
    const fetch = stubFetch([]);
    const main = { ...camera(null, 'main'), looks_through: ['focuser'] };
    open('/focus', [main, focuser], focusRun({ stage: 'cancelled', position: 5000 }));
    const form = within(await screen.findByRole('form', { name: 'Refocus triggers' }));
    const save = form.getByRole('button', { name: 'Save' });
    expect(save).toBeDisabled(); // nothing to change yet
    expect(form.queryByLabelText('Filter change')).toBeNull(); // no wheel
    expect(form.getByLabelText('Minutes')).toBeDisabled();
    await userEvent.click(form.getByLabelText('Interval'));
    expect(save).toBeEnabled();
    await userEvent.clear(form.getByLabelText('Minutes'));
    expect(save).toBeDisabled();
    await userEvent.type(form.getByLabelText('Minutes'), '45');
    await userEvent.click(form.getByLabelText('HFR limit'));
    await userEvent.clear(form.getByLabelText('Max HFR'));
    expect(save).toBeDisabled();
    await userEvent.type(form.getByLabelText('Max HFR'), '3.8');
    await userEvent.click(form.getByLabelText('Temp change'));
    expect(form.getByText(/No temperature data/)).toBeInTheDocument();
    await userEvent.click(form.getByLabelText('Temp change'));
    await userEvent.click(save);
    const request = { camera: 'main', seconds: 3, step: 50, side: 4, save: true };
    const wanted = { request, filter: false, degrees: null, minutes: 45, hfr_percent: null, hfr_limit_px: 3.8 };
    expect(fetch).toHaveBeenLastCalledWith(
      'api/v1/autofocus/triggers',
      expect.objectContaining({ method: 'PUT', body: JSON.stringify(wanted) }),
    );

    // someone, here or elsewhere, has saved it, with a run of their own
    send({ type: 'autofocus_triggers', triggers: [{ ...wanted, request: { ...request, step: 80 }, hfr_percent: 20 }] });
    const now = within(screen.getByRole('form', { name: 'Refocus triggers' }));
    expect(now.getByLabelText('HFR increase')).toBeChecked();
    expect(now.getByLabelText('Percent')).toHaveValue(20);
    expect(now.getByLabelText('Max HFR')).toHaveValue(3.8);
    expect(now.getByText(/^Saved · 3 s, step 80, 4 points\/side/)).toBeInTheDocument();
    expect(now.getByRole('button', { name: 'Save' })).toBeEnabled();

    const reason = { reason: 'filter', from: 'L', to: 'Ha' } as const;
    send({ type: 'autofocus', run: { ...focusRun({ stage: 'starting' }), reason } });
    expect(screen.getByText('Filter L → Ha')).toBeInTheDocument();
    expect(screen.getByText(/Light pending/)).toBeInTheDocument();
    send({ type: 'autofocus', run: { ...focusRun({ stage: 'focused', position: 5010, hfr: 2 }), reason } });
    expect(screen.queryByText(/Light pending/)).toBeNull();
  });

  it('requires explicit release and keeps emergency Stop available in the hold panel', async () => {
    const fetch = stubFetch([]);
    open('/run', [camera(null, 'main')]);
    const action = (name: string) => screen.getByRole('button', { name });
    await userEvent.click(action('Hold all'));
    const panel = within(screen.getByRole('dialog', { name: 'Equipment hold' }));
    await userEvent.click(panel.getByRole('button', { name: 'Stop' }));
    expect(fetch).toHaveBeenCalledWith('api/v1/stop', expect.objectContaining({ method: 'POST' }));
    await userEvent.click(panel.getByRole('button', { name: 'Hold all' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/automation/hold', expect.objectContaining({
      headers: expect.objectContaining({ 'Content-Type': 'application/json' }), body: '{"interrupt":false}',
    }));
    send({ type: 'automation', hold: { since_ms: 750, interrupt: false } });
    expect(action('Start run')).toBeDisabled();
    await userEvent.click(action('Held'));
    await userEvent.click(action('Release'));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/automation/release', expect.objectContaining({
      headers: expect.objectContaining({ 'Content-Type': 'application/json' }), body: '{"since_ms":750}',
    }));
    expect(action('Start run')).toBeDisabled();
    send({ type: 'automation', hold: null });
    expect(action('Start run')).toBeEnabled();
  });

  it('sets automatic flats per filter, checks bounds and keeps fixed steps unchanged', async () => {
    const fetch = stubFetch([]);
    const main = { ...camera(null, 'main'), looks_through: ['wheel', 'angle'] };
    const wheel: DeviceSummary = { ...focuser, id: 'wheel', class: 'filter_wheel',
      state: { class: 'filter_wheel', slots: ['L', 'Ha'], current: 0, moving: false } };
    const angle: DeviceSummary = { ...focuser, id: 'angle', class: 'rotator',
      state: { class: 'rotator', degrees: 0, moving: false, travel: { min_degrees: 0, max_degrees: 120, reversed: false } } };
    open('/runs', [main, wheel, angle]);
    const form = within(screen.getByRole('form', { name: 'New run' }));
    const start = form.getByRole('button', { name: 'Start run' });
    const first = within(form.getByRole('listitem', { name: 'Step 1' }));
    expect(first.queryByLabelText('Flat source')).toBeNull();
    await userEvent.selectOptions(first.getByLabelText('Type'), 'flat');
    await userEvent.selectOptions(first.getByLabelText('Flat source'), 'twilight');
    expect(first.getByLabelText('Start (s)')).toHaveValue(1);
    const adu = first.getByLabelText('Target (ADU)');
    await userEvent.clear(adu);
    await userEvent.type(adu, '63000');
    expect(start).toBeDisabled();
    await userEvent.clear(adu);
    await userEvent.type(adu, '28000');
    await userEvent.type(first.getByLabelText('Mechanical (°)'), '85.5');
    await userEvent.selectOptions(first.getByLabelText('Filter'), 'Ha');
    await userEvent.click(form.getByRole('button', { name: 'Add step' }));
    const next = within(form.getByRole('listitem', { name: 'Step 2' }));
    await userEvent.selectOptions(next.getByLabelText('Type'), 'dark');
    expect(next.queryByLabelText('Flat source')).toBeNull();
    expect(start).toBeEnabled();
    await userEvent.click(start);
    const body = JSON.parse(String(fetch.mock.calls.at(-1)?.[1]?.body));
    expect(body.steps[0]).toMatchObject({ filter: 'Ha', seconds: 1, auto_flat: {
      source: 'twilight', target_adu: 28000, tolerance_percent: 5, min_seconds: 0.01, max_seconds: 30, rotation: 85.5,
    } });
    expect(body.steps[1].auto_flat).toBeUndefined();
  });

  it('checks per-step camera overrides against the active sensor', async () => {
    const fetch = stubFetch([]);
    const main = camera(null, 'main');
    if (main.state?.class !== 'camera') throw new Error('expected camera');
    main.state.gain = { value: 70, min: 0, max: 180 };
    main.state.modes = {
      bins: [1, 2], readout_modes: [0, 3],
      region: { min_width: 8, min_height: 2, width_step: 8, height_step: 2, x_alignment: 4, y_alignment: 2 },
    };
    open('/runs', [main]);
    const form = within(screen.getByRole('form', { name: 'New run' }));
    const start = form.getByRole('button', { name: 'Start run' });
    const step = within(form.getByRole('listitem', { name: 'Step 1' }));
    await userEvent.click(step.getByText('Camera'));
    expect(step.queryByLabelText('Offset')).toBeNull();
    const gain = step.getByLabelText('Gain');
    expect(gain).toHaveAttribute('placeholder', '70');
    await userEvent.type(gain, '200');
    expect(start).toBeDisabled();
    await userEvent.clear(gain);
    await userEvent.type(gain, '0');
    await userEvent.selectOptions(step.getByLabelText('Binning'), '2');
    await userEvent.selectOptions(step.getByLabelText('Readout'), '3');
    await userEvent.click(step.getByLabelText('Crop'));
    expect(step.getByLabelText('Height')).toHaveValue(240);
    const width = step.getByLabelText('Width');
    expect(width).toHaveValue(320);
    await userEvent.clear(width);
    await userEvent.type(width, '159');
    expect(start).toBeDisabled();
    await userEvent.clear(width);
    await userEvent.type(width, '160');
    expect(start).toBeEnabled();
    await userEvent.click(form.getByRole('button', { name: 'Add step' }));
    const second = within(form.getByRole('listitem', { name: 'Step 2' }));
    await userEvent.click(second.getByText('Camera'));
    await userEvent.click(second.getByRole('button', { name: 'Use defaults' }));
    await userEvent.click(start);
    const body = JSON.parse(String(fetch.mock.calls.at(-1)?.[1]?.body));
    expect(body.steps[0].settings).toEqual({
      bin: 2, gain: 0, readout_mode: 3, region: { x: 0, y: 0, width: 160, height: 240 },
    });
    expect(body.steps[1].settings).toBeUndefined();
  });

  it('starts a run of exposures, shows how far it is, and pauses and ends it', async () => {
    const fetch = stubFetch([]);
    const main = { ...camera(null, 'main'), looks_through: ['mount', 'wheel'] };
    const wheel: DeviceSummary = {
      ...focuser,
      id: 'wheel',
      class: 'filter_wheel',
      state: { class: 'filter_wheel', slots: ['L', 'Ha'], current: 0, moving: false },
    };
    open('/runs', [{ ...camera(null), looks_through: ['mount'] }, main, wheel]);
    expect(screen.getByLabelText('Camera')).toHaveValue('main'); // the one with a telescope
    const form = within(screen.getByRole('form', { name: 'New run' }));
    const start = form.getByRole('button', { name: 'Start run' });
    const first = within(form.getByRole('listitem', { name: 'Step 1' }));
    expect(first.queryByRole('button', { name: 'Remove' })).toBeNull();
    await userEvent.selectOptions(first.getByLabelText('Filter'), 'Ha');
    await userEvent.clear(first.getByLabelText('Seconds'));
    expect(start).toBeDisabled();
    await userEvent.type(first.getByLabelText('Seconds'), '300');
    await userEvent.click(form.getByRole('button', { name: 'Add step' }));
    const second = within(form.getByRole('listitem', { name: 'Step 2' }));
    await userEvent.selectOptions(second.getByLabelText('Filter'), 'L');
    await userEvent.clear(second.getByLabelText('Frames'));
    await userEvent.type(second.getByLabelText('Frames'), '2');
    await userEvent.clear(form.getByLabelText('Rounds'));
    await userEvent.type(form.getByLabelText('Rounds'), '2');
    expect(form.getByText(/^24 frames · 2 h/)).toBeInTheDocument();
    await userEvent.click(start);
    const request: ExposureRun['request'] = {
      camera: 'main',
      steps: [
        { filter: 'Ha', seconds: 300, image_type: 'light', count: 10 },
        { filter: 'L', seconds: 300, image_type: 'light', count: 2 },
      ],
      rounds: 2,
      center_on: null,
      guide: null,
      flip: null,
    };
    expect(fetch).toHaveBeenLastCalledWith(
      'api/v1/exposures',
      expect.objectContaining({ method: 'POST', body: JSON.stringify(request) }),
    );

    const run = (stage: ExposureRun['stage'], taken = [10, 1]): ExposureRun => ({
      request,
      started_at_ms: 1_700_000_000_000,
      taken,
      stage,
    });
    const now = (stage: ExposureRun['stage'], taken?: number[]) =>
      send({ type: 'exposure_run', run: run(stage, taken) });
    now({ stage: 'running' });
    expect(screen.queryByRole('form', { name: 'New run' })).toBeNull();
    const shown = within(screen.getByRole('region', { name: 'Active run' }));
    expect(shown.getByText('11 of 24 · 1 h 5 min exposure left')).toBeInTheDocument();
    expect(shown.getByRole('row', { current: 'step' })).toHaveTextContent('L, 300 s1 of 4');
    await userEvent.click(shown.getByRole('button', { name: 'Pause' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/exposures/main/pause', { method: 'POST' });

    send({ type: 'device', device: { ...main, held_by: 'Autofocus' } });
    expect(shown.getByRole('status')).toHaveTextContent('Waiting for Autofocus');
    now({ stage: 'retrying', reason: 'The disk is full', at_ms: 1_700_000_100_000 });
    expect(shown.getByRole('status')).toHaveTextContent('The disk is full');
    await userEvent.click(shown.getByRole('button', { name: 'Retry' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/exposures/main/resume', { method: 'POST' });
    now({ stage: 'paused', reason: 'The mount no longer tracks' });
    expect(shown.getByRole('status')).toHaveTextContent('Paused. The mount no longer tracks');
    expect(shown.getByRole('button', { name: 'Resume' })).toBeDisabled();
    send({ type: 'device', device: main });
    expect(shown.getByRole('button', { name: 'Resume' })).toBeEnabled();
    await userEvent.click(shown.getByRole('button', { name: 'End run' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/exposures/main/end', { method: 'POST' });

    // over: the next starts from its steps
    now({ stage: 'done' }, [20, 4]);
    expect(screen.getByText('Saved')).toBeVisible();
    expect(screen.getByText('24 frames')).toBeVisible();
    expect(screen.queryByText('Next')).toBeNull();
    expect(within(screen.getByRole('region', { name: 'Last run' })).getByText('24 of 24')).toBeInTheDocument();
    const again = within(screen.getByRole('form', { name: 'New run' }));
    expect(again.getAllByRole('listitem')).toHaveLength(2);
    await userEvent.click(within(again.getByRole('listitem', { name: 'Step 1' })).getByRole('button', { name: 'Remove' }));
    expect(again.getByLabelText('Filter')).toHaveValue('L');
    expect(screen.getByText('Ready')).toBeInTheDocument();
    expect(within(screen.getByRole('region', { name: 'Last run' })).getByText('Run complete')).toBeInTheDocument();
  });

  const mount: DeviceSummary = {
    ...focuser,
    id: 'mount',
    class: 'mount',
    name: 'The mount',
    state: {
      class: 'mount',
      ra_hours: 5,
      dec_degrees: -5,
      position_state: 'known',
      pier_side: null,
      tracking: true,
      slewing: false,
      parked: false,
      at_home: false,
      homing: 'search',
      can_set_home: true,
      can_guide: true,
      guide_rate: 0.5,
      model: 'iOptron CEM120-EC2, firmware 210105210105',
      sidereal_zero_ms: null,
      fault: null,
    },
  };
  const m42 = {
    name: 'M 42',
    ra_hours: 5.5,
    dec_degrees: -5.5,
    seconds: 5,
    filter: null,
    tolerance_arcsec: 60,
  };
  const centred = (stage: Centering['stage'], looks: Centering['looks'] = []): Centering => ({
    request: { camera: 'main', on: m42 },
    mount: 'mount',
    started_at_ms: 1_700_000_000_000,
    stage,
    looks,
  });

  it('omits mount operations the driver cannot perform', async () => {
    stubFetch([]);
    const limited = { ...mount, backend: 'indi', state: {
      ...mount.state, homing: 'none', can_set_home: false, can_guide: false,
      controls: { slew: false, track_before_slew: false, park: false, unpark: false, track: true, abort: false },
    } } as DeviceSummary;
    const main = { ...camera(null, 'main'), looks_through: ['mount'] };
    open('/mount', [main, limited]);
    expect(await screen.findByRole('button', { name: 'Stop tracking' })).toBeEnabled();
    for (const name of ['Park', 'Find home', 'Slew & centre', 'Start alignment']) {
      expect(screen.queryByRole('button', { name })).toBeNull();
    }
  });

  it('reviews excluded fields and stops only the active survey after reconnect', async () => {
    const fetch = stubFetch([]);
    const main = { ...camera(null, 'main'), looks_through: ['mount'] };
    const tracking = { ...mount, state: { ...mount.state, parked: false, tracking: true } } as DeviceSummary;
    const snapshot = { type: 'snapshot', site_configured: true, devices: [main, tracking], autofocus: null, guiding: null,
      exposure_runs: [], centering: null, triggers: [] };
    open('/mount', [main, tracking]);
    send(snapshot);
    await userEvent.click(screen.getByText('Pointing survey'));
    expect(screen.queryByText('Start survey')).toBeNull();
    const request = { camera: 'main', seconds: 2 };
    const points = Array.from({ length: 12 }, (_, i) => ({
      ra_hours: i, dec_degrees: 30, altitude: 41, azimuth: 114,
      blocked: i === 1 ? 'Below horizon' : null, sample: null, problem: null,
    }));
    const data = { id: 'first', request, points, previewed_at_ms: 1, expires_at_ms: 120001, stage: { stage: 'preview' } };
    fetch.mockResolvedValueOnce({ json: async () => ({ success: true, data, error: null }) });
    await userEvent.click(screen.getByText('Preview grid'));
    expect(await screen.findByText('11 clear')).toBeVisible();
    expect(screen.getByText('Below horizon')).toBeVisible();
    const last = () => JSON.parse(String(fetch.mock.calls.at(-1)?.[1]?.body));
    expect(last()).toEqual(request);
    await userEvent.click(screen.getByText('Start survey'));
    expect(last()).toEqual({ action: 'start', id: 'first' });
    const survey = { ...data, stage: { stage: 'slewing', point: 3 } };
    send({ type: 'pointing_survey', survey });
    expect(screen.getByText(/Slew 2\/11/)).toBeVisible();
    expect(screen.queryByText('Slew & centre')).toBeNull();
    send({ ...snapshot, survey: { ...survey, id: 'restarted' } });
    await userEvent.click(screen.getByText('Stop survey'));
    expect(last()).toEqual({ action: 'stop', id: 'restarted' });
    send({ type: 'pointing_survey', survey: { ...survey, stage: { stage: 'stopped' } } });
    expect(screen.queryByText('Stop survey')).toBeNull();
  });

  it('follows the live polar correction and targets only the displayed alignment', async () => {
    const fetch = stubFetch([]);
    const main = { ...camera(null, 'main'), looks_through: ['mount'] };
    const tracking = { ...mount, state: { ...mount.state, parked: false, tracking: true } } as DeviceSummary;
    open('/mount', [main, tracking]);
    send({ type: 'snapshot', site_configured: true, devices: [main, tracking], autofocus: null, guiding: null,
      exposure_runs: [], centering: null, triggers: [] });
    await userEvent.click(screen.getByText('Polar alignment'));
    await userEvent.selectOptions(screen.getByLabelText('Direction'), 'west');
    await userEvent.click(screen.getByRole('button', { name: 'Start alignment' }));
    const last = () => JSON.parse(String(fetch.mock.calls.at(-1)?.[1]?.body));
    const request = { camera: 'main', seconds: 2, step_degrees: -20 };
    expect(last()).toEqual({ action: 'start', request });
    const polar = { request, started_at_ms: 123, solves: 1, stage: { stage: 'slewing', point: 2 } };
    send({ type: 'polar_alignment', polar });
    expect(screen.getByText('Slew 2/3')).toBeInTheDocument();
    expect(screen.queryByText('Finish')).toBeNull();
    expect(screen.queryByText('Slew & centre')).toBeNull();
    await userEvent.click(screen.getByText('Stop alignment'));
    expect(last()).toEqual({ action: 'stop', started_at_ms: 123 });
    const corrected = { ...polar, started_at_ms: 321, solves: 4, stage: { stage: 'adjusting' },
      before: { raise_arcmin: 6, east_arcmin: 4, error_arcmin: 7 },
      current: { raise_arcmin: -1.5, east_arcmin: 0.5, error_arcmin: 1.55 } };
    send({ type: 'polar_alignment', polar: corrected });
    expect(screen.getByText('↓ Lower')).toBeInTheDocument();
    expect(screen.getByText('−1.5′')).toBeInTheDocument();
    expect(screen.getByText('+30″')).toBeInTheDocument();
    await userEvent.click(screen.getByText('Finish'));
    expect(last()).toEqual({ action: 'finish', started_at_ms: 321 });
    send({ type: 'polar_alignment', polar: { ...corrected, stage: { stage: 'done' } } });
    expect(screen.getByText('Finished')).toBeInTheDocument();
    expect(screen.queryByText('↓ Lower')).toBeNull();
    expect(screen.getByText(/^Final /)).toBeInTheDocument();
    expect(screen.queryByText('Stop alignment')).toBeNull();
  });

  it('checks a flip before any slew and holds new lights after a stop', async () => {
    const request = { camera: 'main', on: m42, guide: null, flip: { at_minutes: 0, track_until_minutes: null } };
    const preview = {
      request, mount: 'mount', stage: 'preview' as const, from: 'west' as const, to: null, started_at_ms: 1234,
      finished_at_ms: null, centered_at_ms: null, settled_at_ms: null, focused_at_ms: null, off_arcsec: null,
      reason: null, acknowledged: false,
    };
    const fetch = stubFetch(preview);
    const timed = { ...mount, state: { ...mount.state, pier_side: 'west', sidereal_zero_ms: 1_700_000_000_000 } } as DeviceSummary;
    const main = { ...camera(null, 'main'), looks_through: ['mount'] };
    open('/mount', [main, timed], null, [], [], centred({ stage: 'centered', off_arcsec: 12 }));
    await userEvent.click(screen.getByText('Flip check'));
    expect(screen.queryByText('Flip now')).toBeNull();
    await userEvent.click(screen.getByText('Check flip'));
    const command = () => JSON.parse(String(fetch.mock.calls.at(-1)?.[1]?.body));
    expect(command()).toEqual({ action: 'preview', request });
    expect(screen.getByText(/west → east/)).toBeInTheDocument();
    await userEvent.click(screen.getByText('Flip now'));
    expect(command()).toEqual({ action: 'start', expected_side: 'west', request });
    const now = safety({ is: 'unwatched' });
    send({ type: 'safety', safety: { ...now, rehearsal: { ...preview, stage: 'centering' } } });
    expect(screen.queryByRole('form', { name: 'Centre target' })).toBeNull();
    await userEvent.click(screen.getByText('Stop flip'));
    expect(command()).toEqual({ action: 'stop', started_at_ms: 1234 });
    send({ type: 'safety', safety: { ...now, rehearsal: { ...preview, stage: 'stopped', finished_at_ms: 4567, reason: 'Check tracking' } } });
    expect(screen.getByText('Lights held')).toBeInTheDocument();
    await userEvent.click(screen.getByText('Mount checked'));
    expect(command()).toEqual({ action: 'acknowledge', started_at_ms: 1234 });
  });

  it('centres on a target as it is typed, shows each frame, and cancels', async () => {
    const fetch = stubFetch([]);
    const main = { ...camera(null, 'main'), looks_through: ['mount', 'wheel'] };
    open('/mount', [{ ...camera(null), looks_through: ['mount'] }, main, mount]);
    const form = within(screen.getByRole('form', { name: 'Centre target' }));
    expect(form.getByLabelText('Camera')).toHaveValue('main');
    const go = form.getByRole('button', { name: 'Slew & centre' });
    expect(go).toBeDisabled();
    await userEvent.type(form.getByLabelText('Target'), 'M 42');
    await userEvent.type(form.getByLabelText('RA (J2000)'), '5 30');
    await userEvent.type(form.getByLabelText('Dec (J2000)'), '-95');
    await userEvent.tab();
    expect(form.getByRole('status')).toHaveTextContent('Invalid declination');
    expect(go).toBeDisabled();
    await userEvent.clear(form.getByLabelText('Dec (J2000)'));
    await userEvent.type(form.getByLabelText('Dec (J2000)'), '-5 30');
    expect(form.getByRole('status')).toHaveTextContent('5h 30m 00.0s, −5° 30′ 00″');
    await userEvent.click(go);
    expect(fetch).toHaveBeenLastCalledWith(
      'api/v1/centering',
      expect.objectContaining({ method: 'POST', body: JSON.stringify({ camera: 'main', on: m42 }) }),
    );

    send({ type: 'centering', centering: centred({ stage: 'slewing' }) });
    expect(screen.queryByRole('form', { name: 'Centre target' })).toBeNull();
    const { solution } = solve(1) as Extract<ReturnType<typeof solve>, { result: 'solved' }>;
    const looks: Centering['looks'] = [
      { seconds: 5, result: { result: 'unsolved', reason: 'Too few stars' } },
      { seconds: 10, result: { result: 'solved', off_arcsec: 5400, solution } },
    ];
    send({ type: 'centering', centering: centred({ stage: 'looking' }, looks) });
    const shown = within(screen.getByRole('region', { name: 'Centring' }));
    expect(shown.getByRole('row', { name: /Too few stars/ })).toHaveTextContent('1, 5 s');
    expect(shown.getByRole('row', { name: /1.50°/ })).toHaveTextContent('2, 10 s');
    await userEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/centering/cancel', { method: 'POST' });

    // over: the form is back, with the target it had
    send({ type: 'centering', centering: centred({ stage: 'centered', off_arcsec: 12.2 }, looks) });
    const last = within(screen.getByRole('region', { name: 'Last target' }));
    expect(last.getByRole('status')).toHaveTextContent('Centred · 12″ offset');
    expect(screen.getByLabelText('RA (J2000)')).toHaveValue('5h 30m 00.0s');
  });

  it('preserves an exact moving sample and clears it on rename', async () => {
    const motion = { source: 'JPL Horizons · mar099', table: 'a'.repeat(64), sampled_at_ms: 1794096000000,
      valid_from_ms: 1794096000000, valid_until_ms: 1794096360000 };
    const mars: Target = { motion, name: 'Mars', also: '499', kind: 'Planet', ra_hours: 9.6431870463333,
      dec_degrees: 15.930849271, magnitude: null, size_arcmin: null };
    const fetch = stubFetch([mars]);
    open('/mount', [{ ...camera(null, 'main'), looks_through: ['mount'] }, mount]);
    const form = within(screen.getByRole('form', { name: 'Centre target' }));
    const name = form.getByLabelText('Target');
    await userEvent.type(name, 'mars');
    await userEvent.click(await form.findByRole('button', { name: /Mars 499, JPL Horizons/ }));
    expect(form.getByRole('status')).toHaveTextContent('Valid 11-08 00:00 – 00:06 UTC');
    expect(form.getByLabelText('RA (J2000)')).toHaveAttribute('readonly');
    await userEvent.click(form.getByRole('button', { name: 'Slew & centre' }));
    const send = fetch.mock.calls.find(([url]) => url === 'api/v1/centering');
    expect(JSON.parse(String(send?.[1]?.body))).toMatchObject({ on: {
      name: mars.name, ra_hours: mars.ra_hours, dec_degrees: mars.dec_degrees, motion,
    } });
    await userEvent.clear(name);
    expect(form.getByLabelText('RA (J2000)')).not.toHaveAttribute('readonly');
    expect(form.getByLabelText('Dec (J2000)')).toHaveValue('');
    expect(form.getByRole('button', { name: 'Slew & centre' })).toBeDisabled();
  });

  it('finds a target by its name, and never keeps another one’s coordinates', async () => {
    const orion: Target = {
      name: 'M 42',
      also: 'Great Orion Nebula',
      kind: 'Cluster with nebula',
      ra_hours: 5.5,
      dec_degrees: -5.5,
      magnitude: 4,
      size_arcmin: 90,
    };
    const fetch = stubFetch([orion, { ...orion, name: 'M 43', also: null, ra_hours: 5.6 }]);
    open('/mount', [{ ...camera(null, 'main'), looks_through: ['mount'] }, mount]);
    const form = within(screen.getByRole('form', { name: 'Centre target' }));
    const [name, ra, dec] = ['Target', 'RA (J2000)', 'Dec (J2000)'].map((label) => form.getByLabelText(label));
    const go = form.getByRole('button', { name: 'Slew & centre' });
    await userEvent.type(name, 'm 4');
    const found = within(await form.findByRole('list', { name: 'Matches' }));
    const asked = fetch.mock.calls.map(([url]) => url).filter((url) => url.includes('/targets'));
    expect(asked).toEqual(['api/v1/targets?name=m%204']); // once typing paused
    await userEvent.click(found.getByRole('button', { name: 'M 42 Great Orion Nebula, cluster with nebula, 1.50° wide' }));
    expect(form.queryByRole('list')).toBeNull();
    expect(name).toHaveValue('M 42');
    expect(ra).toHaveValue('5h 30m 00.0s');
    expect(dec).toHaveValue('−5° 30′ 00″');
    expect(go).toBeEnabled();

    // another name: the coordinates were the old one's
    await userEvent.type(name, '{Backspace}3');
    expect(ra).toHaveValue('');
    expect(go).toBeDisabled();
    await form.findByRole('list');
    await userEvent.type(name, '{Enter}');
    expect(name).toHaveValue('M 42'); // the likeliest, and nothing has slewed
    expect(fetch).not.toHaveBeenCalledWith('api/v1/centering', expect.anything());

    // but coordinates given by hand stay
    await userEvent.clear(ra);
    await userEvent.type(ra, '6');
    fetch.mockResolvedValue({
      json: () => Promise.resolve({ success: false, data: null, error: 'There is no object catalog.', code: 'not_found' } as never),
    });
    await userEvent.clear(name);
    await userEvent.type(name, 'My field');
    expect(await form.findByText(/There is no object catalog/)).toBeInTheDocument();
    expect(ra).toHaveValue('6');
    expect(go).toBeEnabled();
  });

  it('limits sensor settling and keeps Pause available during cooling', async () => {
    const fetch = stubFetch([]);
    const main = camera(null, 'main');
    if (main.state?.class !== 'camera') throw new Error('expected camera');
    main.state.cooler = { target_c: null, min_c: -40, max_c: 20, power_percent: 0 };
    main.state.temperature_c = 13.4;
    main.state.temperature_at_ms = Date.now();
    open('/runs', [main]);
    const form = within(screen.getByRole('form', { name: 'New run' }));
    const start = form.getByRole('button', { name: 'Start run' });
    await userEvent.click(form.getByLabelText(/Cool sensor/));
    const wait = form.getByLabelText('Timeout (s)');
    await userEvent.clear(wait);
    await userEvent.type(wait, '9');
    expect(start).toBeDisabled();
    await userEvent.type(wait, '0');
    await userEvent.click(start);
    const request = JSON.parse(fetch.mock.calls.at(-1)![1]!.body as string);
    expect(request.cooling).toEqual({ target_c: -10, tolerance_c: 1, settle_seconds: 10, within_seconds: 90 });
    send({ type: 'exposure_run', run: { request, taken: [0], started_at_ms: Date.now(),
      stage: { stage: 'cooling', until_ms: Date.now() + 90_000 } } });
    expect(screen.getByText(/Cooling · 13.4° → -10 ± 1 °C/)).toBeVisible();
    expect(screen.getByRole('button', { name: 'Pause' })).toBeEnabled();
  });

  it('sets a camera’s gain and cools it, within its limits', async () => {
    const fetch = stubFetch([]);
    const plain = camera(null, 'main');
    const cooled = {
      ...plain,
      state: {
        ...plain.state,
        model: 'ZWO ASI2600MM Pro, serial 0123',
        gain: { value: 100, min: 0, max: 700 },
        offset: { value: 50, min: 0, max: 240 },
        temperature_c: 12.34,
        cooler: { target_c: null, power_percent: 0, min_c: -40, max_c: 30 },
      },
    } as DeviceSummary;
    open('/devices', [cooled, camera(null, 'guide')]);
    const card = within(screen.getByRole('article', { name: cooled.name }));
    expect(card.getByText('12.3 °C')).toBeInTheDocument();
    expect(card.getByRole('button', { name: 'Cooler off' })).toBeDisabled();
    const sent = () => JSON.parse(fetch.mock.calls.at(-1)![1]!.body as string) as unknown;

    const gain = card.getByLabelText('Gain (0–700)');
    await userEvent.type(gain, '900');
    expect(card.getByRole('button', { name: 'Set' })).toBeDisabled();
    await userEvent.clear(gain);
    await userEvent.type(gain, '120');
    await userEvent.click(card.getByRole('button', { name: 'Set' }));
    expect(sent()).toMatchObject({ command: 'set_camera', gain: 120, offset: null });

    await userEvent.type(card.getByLabelText('Target (°C)'), '-10');
    await userEvent.click(card.getByRole('button', { name: 'Cool' }));
    expect(sent()).toMatchObject({ command: 'cool', target_c: -10 });
    const cooler = { target_c: -10, power_percent: 60, min_c: -40, max_c: 30 };
    send({ type: 'device', device: { ...cooled, state: { ...cooled.state, cooler } } as DeviceSummary });
    expect(card.getByText('-10 °C · 60%')).toBeInTheDocument();
    expect(card.getByRole('button', { name: 'Cooler off' })).toBeEnabled();
  });

  it('names the mount it found, and says why it has none', () => {
    const lost = {
      ...mount,
      connection: { state: 'lost', reason: 'Open serial port COM4 exclusively: not found. The daemon keeps trying' },
      state: null,
    } as DeviceSummary;
    open('/devices', [lost]);
    const card = within(screen.getByRole('article', { name: 'The mount' }));
    expect(card.getByText(/serial port COM4/)).toBeInTheDocument();
    send({ type: 'device', device: mount });
    expect(card.getByText('iOptron CEM120-EC2, firmware 210105210105')).toBeInTheDocument();
    expect(card.queryByText(/serial port COM4/)).toBeNull();
  });

  it('flips the mount during a run, if it is known when the target crosses the meridian', async () => {
    const fetch = stubFetch([]);
    const main = { ...camera(null, 'main'), looks_through: ['mount'] };
    const timed = { ...mount, state: { ...mount.state, sidereal_zero_ms: 1_700_000_000_000 } } as DeviceSummary;
    open('/runs', [main, timed], null, [], [], centred({ stage: 'centered', off_arcsec: 12 }));
    const form = within(screen.getByRole('form', { name: 'New run' }));
    await userEvent.click(form.getByLabelText('Centre target'));
    const start = form.getByRole('button', { name: 'Start run' });
    const until = form.getByLabelText('Tracking limit (min)');
    await userEvent.type(until, '6');
    expect(start).toBeDisabled(); // later than the flip
    await userEvent.clear(until);
    await userEvent.type(until, '-10');
    await userEvent.click(start);
    const [, sent] = fetch.mock.calls[fetch.mock.calls.length - 1];
    const request = JSON.parse(sent!.body as string) as ExposureRun['request'];
    expect(request.flip).toEqual({ at_minutes: 5, track_until_minutes: -10 });

    const at_ms = 1_700_000_100_000;
    send({ type: 'exposure_run', run: { request, started_at_ms: 1, taken: [0], stage: { stage: 'awaiting_flip', at_ms } } });
    const shown = within(screen.getByRole('region', { name: 'Active run' }));
    expect(shown.getByRole('status')).toHaveTextContent(
      `Meridian flip at ${new Date(at_ms).toLocaleTimeString()}`,
    );
    expect(shown.getByText('5 min past meridian')).toBeInTheDocument();
    expect(shown.getByRole('button', { name: 'Pause' })).toBeEnabled();
  });

  it('keeps cloud recovery visible and pausable on Run', async () => {
    const fetch = stubFetch([]);
    const main = { ...camera(null, 'main'), looks_through: ['mount'] };
    const centering = centred({ stage: 'centered', off_arcsec: 12 });
    open('/runs', [main, mount], null, [], [], centering);
    send({ type: 'snapshot', devices: [main, mount], site_configured: true, autofocus: null,
      centering, guiding: null, triggers: [], exposure_runs: [] });
    const form = within(screen.getByRole('form', { name: 'New run' }));
    await userEvent.click(form.getByLabelText('Centre target'));
    await userEvent.click(form.getByLabelText('Cloud hold'));
    await userEvent.click(form.getByRole('button', {name:'Start run'}));
    const [, sent] = fetch.mock.calls[fetch.mock.calls.length - 1];
    const request = JSON.parse(sent!.body as string) as ExposureRun['request'];
    expect(request.cloud_guard).toBe(true);
    const cloud = {reason:'No stars', retry_at_ms:Date.now()+300_000, expires_at_ms:Date.now()+3_599_000,
      trial: null, blocked: null, reference: 100, field: {on:request.center_on, filter:'R', seconds:30, width:100,height:100,settings:null}};
    const run = {request, cloud, stage:{stage:'running'}, started_at_ms: 1, taken:[0]};
    send({type:'exposure_run',run});
    expect(screen.getByText('Cloud hold · No stars')).toBeVisible();
    expect(screen.getByText(/Retry .*60 min left/)).toBeVisible();
    expect(screen.getByRole('button', {name:'Pause'})).toBeEnabled();
    send({type:'exposure_run',run:{...run,cloud:{...cloud,trial:2}}});
    expect(screen.getByText('Cloud test · 2/2')).toBeVisible();
    send({type:'exposure_run',run:{...run,stage:{stage:'paused',reason:null}}});
    expect(screen.queryByText(/min left/)).toBeNull();
    expect(screen.getByRole('button', {name:'Resume'})).toBeEnabled();
  });

  it('starts a run on a target, and says when the run centres it', async () => {
    const fetch = stubFetch([]);
    const main = { ...camera(null, 'main'), looks_through: ['mount'] };
    open('/runs', [main, mount], null, [], [], centred({ stage: 'centered', off_arcsec: 12 }));
    const form = within(screen.getByRole('form', { name: 'New run' }));
    expect(form.queryByLabelText('RA (J2000)')).toBeNull();
    // it begins with the target that was centred last
    await userEvent.click(form.getByLabelText('Centre target'));
    await userEvent.clear(form.getByLabelText('RA (J2000)'));
    expect(form.getByRole('button', { name: 'Start run' })).toBeDisabled();
    await userEvent.type(form.getByLabelText('RA (J2000)'), '5.5');
    await userEvent.click(form.getByRole('button', { name: 'Start run' }));
    const [, sent] = fetch.mock.calls[fetch.mock.calls.length - 1];
    const request = JSON.parse(sent!.body as string) as ExposureRun['request'];
    expect(request.center_on).toEqual(m42);
    expect(request.flip).toBeNull(); // nobody knows when it crosses the meridian

    send({ type: 'exposure_run', run: { request, started_at_ms: 1, taken: [0], stage: { stage: 'running' } } });
    send({ type: 'device', device: { ...main, held_by: 'Centring' } });
    send({ type: 'centering', centering: centred({ stage: 'slewing' }) });
    const shown = within(screen.getByRole('region', { name: 'Active run' }));
    expect(shown.getByRole('status')).toHaveTextContent('Slewing');
    expect(shown.getByText('M 42')).toBeInTheDocument();
  });

  const guideCamera = { ...camera(null, 'guide'), name: 'Guide camera', looks_through: ['mount'] };
  const settings = {
    camera: 'guide',
    off_axis: false,
    seconds: 2,
    scale_arcsec: 4,
    settle_pixels: 1.5,
    settle_seconds: 10,
    settle_within_seconds: 60,
  };
  const guiding = (stage: Guiding['stage'], more: Partial<Guiding> = {}): Guiding => ({
    request: { settings, recalibrate: false },
    mount: 'mount',
    started_at_ms: 1_700_000_000_000,
    stage,
    calibration: null,
    rms: null,
    warning: null,
    steps: [],
    ...more,
  });
  const guideStep = (frame: number, more: Partial<GuideStep> = {}): GuideStep => ({
    frame,
    at_ms: 1_700_000_000_000 + frame * 2000,
    ra: 0.25,
    dec: -0.5,
    ra_pulse_ms: -120,
    dec_pulse_ms: 0,
    snr: 40,
    hfd: 3.1,
    settling: false,
    ...more,
  });

  it('clears guide dark and backlash confirmations when swapping cameras', async () => {
    stubFetch([]);
    const main = { ...camera(null, 'main'), looks_through: ['mount', 'wheel'] };
    open('/guiding', [main, guideCamera, mount]);
    const user = userEvent.setup();
    const selector = await screen.findByLabelText('Guide camera');
    expect(selector).toHaveValue('guide');
    await user.click(screen.getByText('Guide darks'));
    await user.click(screen.getByLabelText('Camera covered'));
    await user.click(screen.getByText('Guiding Assistant'));
    await user.click(screen.getByLabelText('Test backlash'));
    expect(screen.getByLabelText('Camera covered')).toBeChecked();
    expect(screen.getByLabelText('Test backlash')).toBeChecked();
    for (const camera of ['main', 'guide']) {
      await user.selectOptions(selector, camera);
      expect(selector).toHaveValue(camera);
      expect(screen.getByLabelText('Camera covered')).not.toBeChecked();
      expect(screen.getByLabelText('Test backlash')).not.toBeChecked();
    }
  });

  it('guides with the camera that has least before it, and shows each step', async () => {
    const fetch = stubFetch([]);
    const main = { ...camera(null, 'main'), looks_through: ['mount', 'wheel'] };
    open('/guiding', [main, guideCamera, mount]);
    const form = within(await screen.findByRole('form', { name: 'Guide' }));
    expect(form.getByLabelText('Guide camera')).toHaveValue('guide');
    await userEvent.type(form.getByLabelText('Scale (″/px)'), '4');
    const go = form.getByRole('button', { name: 'Start guiding' });
    expect(form.getByLabelText('Guide path')).toHaveValue('scope');
    await userEvent.selectOptions(form.getByLabelText('Guide path'), 'off_axis');
    expect(form.getByText('Guiding pauses during autofocus.')).toBeInTheDocument();
    await userEvent.clear(form.getByLabelText('Guide exposure (s)'));
    expect(go).toBeDisabled();
    await userEvent.type(form.getByLabelText('Guide exposure (s)'), '2');
    await userEvent.click(go);
    expect(fetch).toHaveBeenLastCalledWith(
      'api/v1/guiding',
      expect.objectContaining({ body: JSON.stringify({ settings: { ...settings, off_axis: true }, recalibrate: false }) }),
    );

    send({ type: 'guiding', guiding: guiding({ stage: 'calibrating', direction: 'west', step: 3 }) });
    expect(screen.queryByRole('form', { name: 'Guide' })).toBeNull();
    const shown = within(screen.getByRole('region', { name: 'Active guiding' }));
    expect(shown.getByRole('status')).toHaveTextContent('Calibrating west, step 3');
    send({ type: 'guiding', guiding: guiding({ stage: 'focusing' }) });
    expect(shown.getByRole('status')).toHaveTextContent('Focus hold');
    expect(screen.getByRole('button', { name: 'Dither' })).toBeDisabled();

    send({ type: 'guiding', guiding: guiding({ stage: 'guiding' }) });
    send({ type: 'guide_step', step: guideStep(1, { settling: true }), rms: null });
    send({ type: 'guide_step', step: guideStep(2), rms: { ra: 0.25, dec: 0.5, total: 0.559, steps: 1 } });
    expect(shown.getByText('2.24″')).toBeInTheDocument();
    const chart = shown.getByRole('img', { name: /over the last 2 steps/ });
    fireEvent.keyDown(chart, { key: 'ArrowRight' });
    const rows = shown.getAllByRole('row', { hidden: true });
    expect(rows[1]).toHaveTextContent('1.00″−2.00″120 ms westnone40');
    expect(rows[2]).toHaveTextContent('Settling');
    await userEvent.click(screen.getByRole('button', { name: 'Dither' }));
    expect(fetch).toHaveBeenLastCalledWith(
      'api/v1/guiding/dither',
      expect.objectContaining({ body: JSON.stringify({ pixels: 5 }) }),
    );
    await userEvent.click(screen.getByRole('button', { name: 'Stop guiding' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/guiding/stop', { method: 'POST' });

    // over: the form is back, with the settings it had
    send({ type: 'guiding', guiding: guiding({ stage: 'failed', reason: 'No star to guide on was found' }) });
    const last = within(screen.getByRole('region', { name: 'Last guiding' }));
    expect(last.getByRole('status')).toHaveTextContent('No star to guide on was found');
    expect(screen.getByLabelText('Scale (″/px)')).toHaveValue(4);
  });

  it('keeps backlash opt-in and distinguishes an incomplete check from a recommendation', async () => {
    const fetch = stubFetch([]);
    const last = guiding({ stage: 'ended' });
    open('/guiding', [guideCamera, mount], null, [], [], null, last);
    await userEvent.click(await screen.findByText('Guiding Assistant'));
    expect(screen.getByLabelText('Test backlash')).not.toBeChecked();
    await userEvent.click(screen.getByLabelText('Test backlash'));
    expect(screen.getByText(/Moves Dec/)).toBeInTheDocument();
    await userEvent.click(screen.getByRole('button', { name: 'Start test' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/guiding/assistant',
      expect.objectContaining({ body: JSON.stringify({ settings, duration_seconds: 120, backlash: true }) }));
    const assistant = {
      duration_seconds: 120, elapsed_seconds: 120, samples: 42, backlash: true, complete: false,
      drift: { ra_per_min: 1.25, dec_per_min: -1.1, ra_rms: .5, dec_rms: .25, snr: 30, polar_error_arcmin: 3.2 },
      direction: 'north' as const, pulse_ms: 750, pulses: 1, result: null, recommendation: null,
    };
    send({ type: 'guiding', guiding: guiding({ stage: 'backlash' }, { assistant }) });
    expect(screen.getByText('Pulse 1 · north · 750 ms')).toBeInTheDocument();
    expect(screen.queryByText('Suggested settings')).toBeNull();
    expect(screen.getByText('5.00″')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Dither' })).toBeNull();
    await userEvent.click(screen.getByRole('button', { name: 'Cancel test' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/guiding/stop', { method: 'POST' });
    send({ type: 'guiding', guiding: guiding({ stage: 'ended' }, { assistant }) });
    expect(screen.getByText('Test cancelled')).toBeInTheDocument();
    const result = { pixels: 1, milliseconds: 500, sigma_ms: 22, problem: null, north: [0, 1, 2], south: [3, 3, 2, 1] };
    const recommendation = { min_seconds: 1, max_seconds: 2, ra_min_move: .1, dec_min_move: .11, backlash_ms: 500 };
    send({ type: 'guiding', guiding: guiding({ stage: 'ended' }, { assistant: {
      ...assistant, result, recommendation, pulses: 7, direction: null, complete: true,
    } }) });
    const report = within(screen.getByRole('region', { name: 'Guide test' }));
    expect(report.getByRole('img')).toHaveAccessibleName('Dec travel by pulse');
    expect(report.getByText(/500 ± 22/)).toBeInTheDocument();
    expect(report.getByText('1.0–2.0 s')).toBeInTheDocument();
    expect(report.getByText('0.11 px')).toBeInTheDocument();
  });

  it('reviews calibration quality, history and the retry decision on Run', async () => {
    const fetch = stubFetch([]);
    const main = { ...camera(null, 'main'), looks_through: ['mount', 'wheel'] };
    const calibration = {
      made_at_ms: Date.now() - 2 * 3600_000,
      ra_steps: 12, dec_steps: 8, ra_rate: 2.1, dec_rate: 2.2, pier_side: 'west' as const,
      ra_degrees: -110, dec_degrees: -8, declination: 23, axis_error: 12,
      problem: 'Axes out of square',
    };
    const last = guiding({ stage: 'held', reason: 'Check calibration · Axes out of square' }, {
      calibration, request: { settings: { ...settings, poor_calibration: 'hold' }, recalibrate: false },
    });
    open('/guiding', [main, guideCamera, mount], null, [], [], null, last);
    const report = within(await screen.findByRole('region', { name: 'Calibration' }));
    expect(report.getByText(/Pier west/)).toHaveTextContent('2 h ago');
    expect(report.getByText(/Axis error/)).toHaveTextContent('Axis error 12.0°');
    expect(report.getAllByRole('row')[1]).toHaveTextContent('RA12-110.0°2.10');
    const policy = screen.getByRole('combobox', { name: 'Poor calibration' });
    expect(policy).toHaveValue('hold');
    await userEvent.selectOptions(policy, 'recalibrate');
    expect(screen.getByText('Recalibrate once, then hold.')).toBeInTheDocument();
    await userEvent.click(screen.getByRole('button', { name: 'Start guiding' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/guiding',
      expect.objectContaining({ body: JSON.stringify({ settings: { ...settings, poor_calibration: 'recalibrate' }, recalibrate: false }) }));
    send({ type: 'guiding', guiding: guiding({ stage: 'guiding' }, {
      calibration, rms: { ra: 0.15, dec: 0.2, total: 0.25, steps: 25 },
    }) });
    await userEvent.click(screen.getByRole('link', { name: 'Run' }));
    const link = await screen.findByRole('link', { name: 'Inspect guiding' });
    expect(link).toHaveTextContent('1.00″ RMS');
    expect(link).toHaveTextContent('Axes out of square');
    await userEvent.click(link);
    expect(await screen.findByRole('region', { name: 'Calibration' })).toBeInTheDocument();
  });

  it('starts a run that guides and dithers, and says what it waits for', async () => {
    const fetch = stubFetch([]);
    const main = { ...camera(null, 'main'), looks_through: ['mount', 'wheel'] };
    open('/runs', [guideCamera, main, mount], null, [], [], null, guiding({ stage: 'ended' }));
    const form = within(screen.getByRole('form', { name: 'New run' }));
    await userEvent.click(form.getByLabelText('Guide lights'));
    expect(form.getByLabelText('Guide camera')).toHaveValue('guide');
    await userEvent.selectOptions(form.getByLabelText('RA guide'), 'predictive');
    const cycle = form.getByLabelText('Worm (s)');
    await userEvent.type(cycle, '3');
    expect(form.getByRole('button', { name: 'Start run' })).toBeDisabled();
    expect(form.getByText(/half a worm cycle/)).toBeInTheDocument();
    await userEvent.clear(cycle);
    await userEvent.type(cycle, '479.4');
    await userEvent.click(form.getByText('Star loss · Finish light'));
    await userEvent.selectOptions(form.getByLabelText('On loss'), 'retry');
    const grace = form.getByLabelText('Grace (s)');
    await userEvent.clear(grace);
    await userEvent.type(grace, '8');
    const every = form.getByLabelText('Every (lights)');
    await userEvent.clear(every);
    expect(form.getByRole('button', { name: 'Start run' })).toBeDisabled();
    await userEvent.type(every, '3');
    await userEvent.click(form.getByRole('button', { name: 'Start run' }));
    const request = {
      camera: 'main',
      steps: [{ filter: null, seconds: 60, image_type: 'light', count: 10 }],
      rounds: 1,
      center_on: null,
      guide: { settings: { ...settings, predictive_pec: { worm_seconds: 479.4 } }, loss: { after_seconds: 8, interrupt: true, retries: 2 }, dither: { every: 3, pixels: 5 } },
      flip: null,
    } satisfies ExposureRun['request'];
    expect(fetch).toHaveBeenLastCalledWith(
      'api/v1/exposures',
      expect.objectContaining({ body: JSON.stringify(request) }),
    );

    const run = { request, started_at_ms: 1, taken: [0], stage: { stage: 'running' } };
    send({ type: 'exposure_run', run });
    send({ type: 'guiding', guiding: guiding({ stage: 'settling' }) });
    const shown = within(screen.getByRole('region', { name: 'Active run' }));
    expect(shown.getByRole('status')).toHaveTextContent('Settling');
    send({ type: 'device', device: { ...main, running: { command: 'expose', image_type: 'light', seconds: 60, save: true } } });
    send({ type: 'guiding', guiding: guiding({ stage: 'star_lost' }, { lost_since_ms: Date.now() }) });
    expect(shown.getByRole('status')).toHaveTextContent('Star lost');
    expect(shown.getByText(/Retry in \d+ s/)).toBeInTheDocument();
    send({ type: 'device', device: main });
    send({ type: 'guiding', guiding: guiding({ stage: 'settling' }) });
    expect(shown.getByText('guide')).toBeInTheDocument();
    expect(shown.getByText('Every 3 lights')).toBeInTheDocument();
    send({ type: 'guiding', guiding: guiding({ stage: 'guiding' }) });
    expect(shown.getByRole('status')).toHaveTextContent('Preparing');
    send({ type: 'device', device: { ...main, running: { command: 'expose', seconds: 60, image_type: 'light', save: true } } });
    expect(shown.getByRole('status')).toHaveTextContent('Exposing · Light, 60 s');
    expect(shown.getByText('#2 · Light, 60 s')).toBeInTheDocument();
  });

  it('asks before a mount that is lost searches, and before it is believed', async () => {
    const fetch = stubFetch([]);
    const at = (to: Partial<Extract<DeviceSummary['state'], { class: 'mount' }>>): DeviceSummary => ({
      ...mount,
      state: { ...mount.state, ...to } as DeviceSummary['state'],
    });
    const sent = () => fetch.mock.calls.map(([, init]) => init?.body).filter(Boolean);
    open('/devices', [mount]);
    const card = within(screen.getByRole('article', { name: 'The mount' }));
    // one that knows where it is goes home as it goes anywhere
    expect(card.queryByRole('button', { name: 'Set home' })).toBeNull();
    await userEvent.click(card.getByRole('button', { name: 'Find home' }));
    expect(sent()).toEqual(['{"command":"find_home"}']);

    send({ type: 'device', device: at({ position_state: 'unknown' }) });
    await userEvent.click(card.getByRole('button', { name: 'Find home' }));
    await userEvent.click(within(card.getByRole('group', { name: 'Find home' })).getByRole('button', { name: 'Cancel' }));
    await userEvent.click(card.getByRole('button', { name: 'Confirm position' }));
    expect(sent()).toHaveLength(1);
    // found from elsewhere: there is nothing left to confirm
    send({ type: 'device', device: at({ position_state: 'assumed' }) });
    expect(card.queryByRole('group', { name: 'Confirm position' })).toBeNull();
    await userEvent.click(card.getByRole('button', { name: 'Set home' }));
    expect(card.getByText(/counterweight down/)).toBeInTheDocument();
    await userEvent.click(card.getByRole('button', { name: 'Confirm home' }));
    expect(sent()).toEqual(['{"command":"find_home"}', '{"command":"set_home"}']);

    // without home sensors, a lost mount cannot go home by itself
    send({ type: 'device', device: at({ position_state: 'unknown', homing: 'go_to', can_set_home: false }) });
    expect(card.queryByRole('button', { name: 'Find home' })).toBeNull();
    expect(card.queryByRole('button', { name: 'Set home' })).toBeNull();
    expect(card.getByRole('button', { name: 'Confirm position' })).toBeEnabled();
  });

  it('keeps mount readings and tracking controls beside the target form', async () => {
    const fetch = stubFetch([]);
    open('/mount', [{ ...camera(null, 'main'), looks_through: ['mount'] }, mount]);
    const status = within(screen.getByRole('article', { name: mount.name }));
    expect(status.getByText('Tracking')).toBeInTheDocument();
    expect(status.queryByRole('button', { name: 'Slew' })).toBeNull();
    await userEvent.click(status.getByRole('button', { name: 'Stop tracking' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/devices/mount/commands',
      expect.objectContaining({ body: '{"command":"tracking","enabled":false}' }));
    expect(screen.getByRole('button', { name: 'Slew & centre' })).toBeDisabled();
  });

  it('retains manual mount controls on a rig without cameras', () => {
    stubFetch([]);
    open('/mount', [mount]);
    expect(screen.getByText('No mounted camera')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Park' })).toBeEnabled();
    expect(screen.getByRole('button', { name: 'Slew' })).toBeDisabled();
  });

  it('keeps refraction separate from slew and clears stale estimates', async () => {
    const fetch = stubFetch({
      at_ms: Date.now(), geometric_degrees: 30, observed_degrees: 30.02283577,
      lift_arcsec: 82.20878, low: false, azimuth_degrees: null, orientation: null,
    });
    const user = userEvent.setup();
    const main = { ...camera(null, 'main'), looks_through: ['mount'] };
    open('/mount', [main, mount]);
    await user.click(await screen.findByText('Refraction'));
    const form = within(screen.getByRole('form', { name: 'Refraction' }));
    await user.type(form.getByLabelText('Altitude (°)'), '30');
    await user.type(form.getByLabelText('Pressure (hPa)'), '830');
    await user.type(form.getByLabelText('Air (°C)'), '10{Enter}');
    expect(await form.findByRole('status')).toHaveTextContent('Lift · 82.2″');
    expect(fetch).toHaveBeenLastCalledWith('api/v1/refraction', expect.objectContaining({
      method: 'POST', body: JSON.stringify({
        field: { source: 'altitude', degrees: 30 },
        conditions: { pressure_hpa: 830, temperature_c: 10, humidity_percent: 50, wavelength_nm: 550 },
      }),
    }));
    expect(fetch.mock.calls.some(([url]) => url.includes('centering'))).toBe(false);
    await user.clear(form.getByLabelText('Air (°C)'));
    expect(form.queryByRole('status')).toBeNull();
  });

  it('says on the Mount page that the mount is lost, and finds it from there', async () => {
    const fetch = stubFetch([]);
    const main = { ...camera(null, 'main'), looks_through: ['mount'] };
    const lost = { ...mount, state: { ...mount.state, position_state: 'unknown' } as DeviceSummary['state'] };
    open('/mount', [main, lost]);
    const shown = within(screen.getByRole('region', { name: 'The mount' }));
    expect(shown.getByRole('status')).toHaveTextContent('Position unknown');
    await userEvent.type(screen.getByLabelText('RA (J2000)'), '6');
    await userEvent.type(screen.getByLabelText('Dec (J2000)'), '-10');
    expect(screen.getByRole('button', { name: 'Slew & centre' })).toBeDisabled();
    await userEvent.click(shown.getByRole('button', { name: 'Find home' }));
    await userEvent.click(shown.getByRole('button', { name: 'Start homing' }));
    expect(fetch).toHaveBeenLastCalledWith(
      'api/v1/devices/mount/commands',
      expect.objectContaining({ body: '{"command":"find_home"}' }),
    );
    send({ type: 'device', device: mount });
    expect(screen.queryByRole('region', { name: 'The mount' })).toBeNull();
    expect(screen.getByRole('button', { name: 'Slew & centre' })).toBeEnabled();
  });

  it('keeps a partial controller setup visible in Run with only stops on Mount', async () => {
    const fetch = stubFetch([]);
    const main = { ...camera(null, 'main'), looks_through: ['mount'] };
    const reason = 'Mount setup interrupted. Reconnect with tracking stopped';
    const stuck = (slewing: boolean): DeviceSummary => ({ ...mount, backend: 'regain',
      connection: { state: 'faulted', reason },
      state: { ...mount.state, position_state: 'unknown', fault: reason, tracking: true,
        slewing, sidereal_zero_ms: null } as DeviceSummary['state'] });
    open('/run', [main, stuck(true)]);
    const link = screen.getByRole('link', { name: 'Check mount' });
    expect(link.closest('.run-status')).toHaveTextContent('Mount fault');
    await userEvent.click(link);
    const card = within(await screen.findByRole('region', { name: 'The mount' }));
    expect(card.getByText(reason)).toBeInTheDocument();
    expect(card.getByRole('status')).not.toHaveTextContent('Homing');
    expect(screen.queryByRole('button', { name: /Find home|Slew|Confirm position|Park/ })).toBeNull();
    await userEvent.click(card.getByRole('button', { name: 'Abort' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/devices/mount/commands',
      expect.objectContaining({ body: '{"command":"abort"}' }));
    send({ type: 'device', device: stuck(false) });
    await userEvent.click(card.getByRole('button', { name: 'Stop tracking' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/devices/mount/commands',
      expect.objectContaining({ body: '{"command":"tracking","enabled":false}' }));
  });

  it('shows a bridge interruption in Run and confirms it only after three stopped samples', async () => {
    const fetch = stubFetch([]);
    const main = { ...camera(null, 'main'), looks_through: ['mount'] };
    const held = (readings: number, tracking: boolean): DeviceSummary => ({
      ...mount, backend: 'indi',
      position_check: { reason: 'connection_lost', at_ms: Date.now(), readings },
      state: { ...mount.state, position_state: 'unknown', homing: 'go_to', tracking,
        can_set_home: false, slewing: false } as DeviceSummary['state'],
    });
    open('/run', [main, held(0, true)]);
    const link = screen.getByRole('link', { name: 'Verify position' });
    expect(link.closest('.run-status')).toHaveTextContent('Mount disconnected');
    await userEvent.click(link);
    const card = within(await screen.findByRole('region', { name: 'The mount' }));
    expect(card.queryByRole('button', { name: 'Find home' })).toBeNull();
    expect(card.getByRole('button', { name: 'Verify position' })).toBeDisabled();
    await userEvent.click(card.getByRole('button', { name: 'Stop tracking' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/devices/mount/commands',
      expect.objectContaining({ body: '{"command":"tracking","enabled":false}' }));
    send({ type: 'device', device: held(2, false) });
    expect(card.getByRole('alert')).toHaveTextContent('2/3');
    expect(card.getByRole('button', { name: 'Verify position' })).toBeDisabled();
    send({ type: 'device', device: held(3, false) });
    await userEvent.click(card.getByRole('button', { name: 'Verify position' }));
    expect(card.getByRole('group', { name: 'Verify position' })).toHaveTextContent('pier side');
    await userEvent.click(card.getByRole('button', { name: 'Confirm position' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/devices/mount/commands',
      expect.objectContaining({ body: '{"command":"confirm_position"}' }));
  });

  it('keeps Stop visible through readback and blocks motion after an interrupted home', async () => {
    const fetch = stubFetch([]);
    const main = { ...camera(null, 'main'), looks_through: ['mount'] };
    const check = { issued: 11, started_at_ms: Date.now() - 4000, finished_at_ms: null, position: null, reason: null };
    const searching: DeviceSummary = { ...mount, held_by: 'Find home', running: { command: 'find_home' }, home: check };
    open('/mount', [main, searching]);
    expect(screen.getByText(/Finding home/)).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Slew & centre' })).toBeNull();
    send({ type: 'device', device: { ...searching, state: { ...mount.state, at_home: true, tracking: false } as DeviceSummary['state'] } });
    expect(screen.getByText(/Checking home/)).toBeInTheDocument();
    await userEvent.click(screen.getByRole('button', { name: 'Stop home' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/devices/mount/commands', expect.objectContaining({ body: '{"command":"abort"}' }));
    send({ type: 'device', device: { ...mount, home: check } });
    expect(screen.getByText(/Home interrupted/)).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Find home' })).toBeEnabled();
    expect(screen.queryByRole('button', { name: 'Park' })).toBeNull();
    send({ type: 'device', device: { ...mount, home: { ...check, position: 'known', finished_at_ms: check.started_at_ms + 2700 } } });
    expect(screen.getByText(/Last home · Known · 2.7 s/)).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Park' })).toBeEnabled();
  });

  it('offers no target to a camera without a mount', () => {
    open('/runs', [camera(null)]);
    expect(screen.queryByLabelText('Centre target')).toBeNull();
  });

  it('holds back a device that autofocus is using, but for Abort', () => {
    stubFetch([]);
    open('/devices', [{ ...focuser, held_by: 'Autofocus' }]);
    expect(screen.getByText('Busy · Autofocus')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: '+100' })).toBeDisabled();
    expect(screen.getByRole('button', { name: 'Abort' })).toBeEnabled();
  });

  it('says a command may have run when no answer came', async () => {
    stubFetch([]);
    open('/devices', [focuser]);
    vi.stubGlobal('fetch', vi.fn().mockRejectedValue(new TypeError('Failed to fetch')));
    await userEvent.click(screen.getByRole('button', { name: '+100' }));
    expect(screen.getByRole('alert')).toHaveTextContent('The command may have run');
  });

  it('offers Abort while a device runs a command, and holds the others back', async () => {
    const fetch = stubFetch([]);
    open('/devices', [focuser]);
    expect(screen.queryByRole('button', { name: 'Abort' })).toBeNull();

    // started from some other page
    send({
      type: 'device',
      device: { ...focuser, running: { command: 'move_focuser', position: 9000 } },
    });
    expect(screen.getByText('Running · Move to 9000')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: '+100' })).toBeDisabled();
    await userEvent.click(screen.getByRole('button', { name: 'Abort' }));
    expect(fetch).toHaveBeenLastCalledWith(
      'api/v1/devices/focuser/commands',
      expect.objectContaining({ body: '{"command":"abort"}' }),
    );

    send({ type: 'device', device: focuser });
    expect(screen.queryByRole('button', { name: 'Abort' })).toBeNull();
    expect(screen.getByRole('button', { name: '+100' })).toBeEnabled();
  });

  const captureRun = (stage: ExposureRun['stage']): ExposureRun => ({
    request: {
      camera: 'guide',
      steps: [{ filter: null, seconds: 2, image_type: 'light', count: 8 }],
      rounds: 1, center_on: null, guide: null, flip: null,
    },
    started_at_ms: 1_700_000_000_000,
    taken: [3],
    stage,
  });

  it('keeps live alerts read-only, private and specific to fresh transitions', async () => {
    const session: Session = { accounts: true, name: 'sky', live: true, role: 'view' };
    const fetch = stubDaemon(session);
    const allow = vi.fn(async () => 'granted');
    const popups: Array<{ title: string; options: NotificationOptions; close: () => void }> = [];
    class Popup {
      static permission = 'default';
      static requestPermission = async () => { Popup.permission = await allow(); return Popup.permission; };
      close = vi.fn();
      constructor(title: string, options: NotificationOptions) { popups.push({ title, options, close: this.close }); }
    }
    vi.stubGlobal('Notification', Popup);
    vi.stubGlobal('isSecureContext', true);
    const run = (stage: ExposureRun['stage']) => ({ type: 'exposure_run', run: captureRun(stage) });
    const snapshot = () => send({ type: 'snapshot', devices: [camera(null)], exposure_runs: [captureRun({ stage: 'running' })], triggers: [] });
    open('/journal?view=alerts', [camera(null)], null, [], [captureRun({ stage: 'running' })]);
    await screen.findByText('View only');
    await waitFor(() => expect(screen.getByRole('button', { name: 'Enable' })).toBeEnabled());
    expect(allow).not.toHaveBeenCalled();
    await userEvent.click(screen.getByRole('button', { name: 'Enable' }));
    await screen.findByText('Turn off');
    expect(popups.map(p => p.title)).toEqual(['Alerts on']);
    const pause = run({ stage: 'paused', reason: 'Check drive /local/private' });
    send(pause);
    send(pause);
    expect(screen.getByText('Check drive /local/private')).toBeInTheDocument();
    expect(popups[1].options.body).toBe('guide · 3/8 · Review hold');
    send(run({ stage: 'running' }));
    send({ type: 'safety', safety: safety({ is: 'unsafe', reason: 'Rain' }) });
    send({ type: 'safety', safety: safety({ is: 'unsafe', reason: 'Rain 2' }) });
    send({ type: 'safety', safety: safety({ is: 'safe' }) });
    expect(popups.map(p => p.title)).toEqual(['Alerts on', 'Run paused', 'Run resumed', 'Safety hold', 'Safety clear']);
    expect(popups[1].close).toHaveBeenCalled();
    const old = FakeEventSource.last;
    act(() => old.fail(FakeEventSource.CONNECTING));
    expect(popups.at(-1)?.close).toHaveBeenCalled();
    act(() => old.open());
    send(pause);
    send(run({ stage: 'running' }));
    act(() => old.dispatchEvent(new Event('current')));
    send(run({ stage: 'done' }));
    send(run({ stage: 'done' }));
    expect(popups).toHaveLength(6);
    expect(popups.at(-1)?.title).toBe('Run complete');
    snapshot();
    expect(popups).toHaveLength(6);
    expect(screen.getByRole('link', { name: 'Review frames' })).toHaveAttribute('href', '/run/guide?history=1');
    expect(screen.queryByRole('button', { name: 'Resume' })).toBeNull();
    expect(fetch.mock.calls.every(([, init]) => !init?.method || init.method === 'GET')).toBe(true);
    session.role = null;
    act(() => old.fail(FakeEventSource.CONNECTING));
    await waitFor(() => expect(screen.queryByText('Run complete')).toBeNull());
    expect(popups.at(-1)?.close).toHaveBeenCalled();
    act(() => old.send({ version: ++version, ...pause }));
    expect(popups).toHaveLength(6);
  });

  it('keeps faults in the console when browser permission is denied', async () => {
    stubDaemon({ accounts: false, role: 'configure', name: null });
    vi.stubGlobal('Notification', { permission: 'default', requestPermission: vi.fn(async () => 'denied') });
    vi.stubGlobal('isSecureContext', true);
    open('/journal?view=alerts', [camera(null)]);
    await waitFor(() => expect(screen.getByRole('button', { name: 'Enable' })).toBeEnabled());
    await userEvent.click(screen.getByRole('button', { name: 'Enable' }));
    await screen.findByText(/Blocked by browser/);
    const fault = { ...camera(null), connection: { state: 'lost', reason: 'USB disconnected' } };
    send({ type: 'device', device: fault });
    send({ type: 'device', device: fault });
    expect(screen.getAllByText('USB disconnected')).toHaveLength(1);
    send({ type: 'device', device: camera(null) });
    expect(screen.getByText('Device reconnected')).toBeInTheDocument();
    await userEvent.click(screen.getByRole('button', { name: 'Clear alerts' }));
    expect(screen.queryByText('USB disconnected')).toBeNull();
  });

  it('checks a saved sequence as a viewer without offering controls', async () => {
    const fetch = stubDaemon({ accounts: true, name: 'vic', role: 'view' });
    open('/run', [camera(null)]);
    const { request } = captureRun({ stage: 'running' });
    await screen.findByText('View only');
    send({ type: 'sequences', sequences: [{ name: 'Sweep', request }] });
    expect(screen.getByLabelText('Sequence')).toHaveValue('Sweep');
    const data = {
      request, frames: 8, checked_at_ms: Date.now(), min_seconds: 16, max_seconds: 16,
      claims: [{ device: 'guide', class: 'camera', uses: ['expose'], connected: true, busy: false }],
      blockers: ['Save pending'], warnings: [],
    };
    fetch.mockResolvedValueOnce({ json: async () => ({ success: true, data, error: null }) });
    await userEvent.click(screen.getByRole('button', { name: 'Check' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/exposures/check', {
      method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(request),
    });
    expect(await screen.findByText('Blocked')).toBeInTheDocument();
    expect(screen.getByText('Save pending')).toBeInTheDocument();
    expect(screen.getByText('8 × Light, 2 s')).toBeInTheDocument();
    expect(screen.getByText('Capture')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Start run' })).toBeNull();
    await userEvent.click(screen.getByRole('button', { name: 'Close check' }));
    expect(screen.queryByText('Save pending')).toBeNull();
  });

  it('retries just the matching save without resuming or sending another exposure', async () => {
    const fetch = stubFetch([]);
    const run = captureRun({ stage: 'paused', reason: null });
    const failed = frame(4, { retry_save: 71, run_frame: [run.started_at_ms, 4] });
    open('/run', [camera(failed)], null, [], [run]);
    expect(document.querySelector('.run-next strong')).toHaveTextContent('Retry save');
    await userEvent.click(screen.getByRole('button', { name: 'Retry save' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/devices/guide/commands', expect.objectContaining({
      method: 'POST', body: JSON.stringify({ command: 'retry_save', issued: 71 }),
    }));
    send({ type: 'device', device: camera(frame(4, { file: 'original.xisf', capture_id: 71 })) });
    expect(screen.queryByRole('button', { name: 'Retry save' })).toBeNull();
    expect(screen.getByRole('button', { name: 'Resume' })).toBeEnabled();
  });

  it('restores only this camera’s last saved frame until the first live exposure', async () => {
    const old = frame(2, { capture_id: 82, file: 'old.xisf' });
    const fetch = stubFetch([]);
    fetch.mockImplementation((url: string) => {
      const data = url === 'api/v1/captures/82'
        ? { camera: 'guide', frame: old, analysis: analysis(2), solve: null }
        : url === 'api/v1/captures?limit=1&camera=guide'
          ? [{ device: 'guide', record: { kind: 'frame_saved', issued: 82 } }]
          : [];
      return Promise.resolve({ json: () => Promise.resolve({ success: true, data, error: null }) });
    });
    open('/run/guide', [camera(null), camera(null, 'main')], null, [], [captureRun({ stage: 'running' })]);
    const label = await screen.findByText('Last saved');
    expect(label.parentElement).toHaveTextContent('XISF');
    expect(label.parentElement?.querySelector('time')).toHaveAttribute('datetime', new Date(old.started_at_ms).toISOString());
    expect(probe()).toHaveAttribute('src', 'api/v1/captures/82/preview');
    expect(screen.getByRole('button', { name: 'Pause' })).toBeEnabled();
    expect(screen.getByText('Next')).toBeVisible();
    fireEvent.error(probe());
    expect(screen.getByText('File unavailable')).toBeVisible();
    expect(screen.getByRole('button', { name: 'Frame history' })).toBeEnabled();
    const picker = () => screen.getByRole('combobox', { name: 'Camera' });
    await userEvent.selectOptions(picker(), 'main');
    expect(screen.getByText('No frame')).toBeVisible();
    expect(probe()).toBeNull();
    expect(fetch.mock.calls.some(([url]) => url === 'api/v1/captures?limit=1&camera=main')).toBe(true);
    await userEvent.selectOptions(picker(), 'guide');
    await screen.findByText('Last saved');
    send({ type: 'device', device: camera(frame(1)) });
    expect(probe().getAttribute('src')).toMatch(/\/frames\/.*-1$/);
    expect(screen.queryByText('Last saved')).toBeNull();
  });

  it('keeps an older frame link when Run pins the default camera', async () => {
    const old = frame(2, { capture_id: 82, file: 'old.fits' });
    const fetch = stubFetch([]);
    fetch.mockImplementation((url: string) => {
      const data = url === 'api/v1/captures/82'
        ? { camera: 'guide', frame: old, analysis: analysis(2), solve: null } : [];
      return Promise.resolve({ json: () => Promise.resolve({ success: true, data, error: null }) });
    });
    open('/run?capture=82', [camera(frame(6)), camera(null, 'main')]);
    await waitFor(() => expect(probe()).toHaveAttribute('src', 'api/v1/captures/82/preview'));
    expect(screen.getByText('Saved #82')).toBeVisible();
    await userEvent.click(screen.getByRole('button', { name: 'Live' }));
    expect(screen.queryByText('Saved #82')).toBeNull();
  });

  it('keeps a saved frame selected while the run takes a new light and returns to Live', async () => {
    const old = frame(2, { capture_id: 82, file: 'old.fits', object: 'M 42', filter: 'Ha' });
    const uploaded_at_ms = old.started_at_ms + 30000;
    const fetch = stubFetch([]);
    fetch.mockImplementation((url: string) => {
      const data = url === 'api/v1/captures/82'
        ? { camera: 'guide', frame: old, analysis: analysis(2), solve: solve(2), uploaded_at_ms }
        : url.startsWith('api/v1/captures?')
          ? [{ seq: 91, device: 'guide', at_ms: old.started_at_ms, uploaded_at_ms, record: { kind: 'frame_saved', issued: 82, file: 'old.fits', frame: old } }]
          : [];
      return Promise.resolve({ json: () => Promise.resolve({ success: true, data, error: null }) });
    });
    open('/run', [camera(frame(5))], null, [], [captureRun({ stage: 'running' })]);
    await userEvent.click(screen.getByRole('button', { name: 'Frame history' }));
    expect(await screen.findByText(/Guard · Uploaded/)).toBeVisible();
    await userEvent.click(await screen.findByText(/^#82 · M 42/));
    await waitFor(() => expect(probe()).toHaveAttribute('src', 'api/v1/captures/82/preview'));
    load(probe(), 640, 480);
    expect(screen.getByText(/Guard upload/)).toBeVisible();
    send({ type: 'device', device: camera(frame(6)) });
    expect(probe()).toHaveAttribute('src', 'api/v1/captures/82/preview');
    expect(screen.getByText('Saved #82')).toBeVisible();
    expect(screen.getByRole('button', { name: 'Pause' })).toBeVisible();
    expect(screen.getByText('Next')).toBeVisible();
    await userEvent.click(screen.getByRole('button', { name: 'Live' }));
    expect(probe().getAttribute('src')).toMatch(/\/frames\/.*-6$/);
    expect(screen.queryByText('Saved #82')).toBeNull();
  });

  it('sends a local stop time as an absolute cutoff and shows why the run ended', async () => {
    const fetch = stubFetch([]);
    open('/runs', [camera(null)]);
    await userEvent.click(screen.getByText('Stop when'));
    expect(screen.queryByLabelText(/Dawn/)).toBeNull();
    const local = '2032-04-25T04:30';
    const at_ms = new Date(local).getTime();
    fireEvent.change(screen.getByLabelText('Stop time (local)'), { target: { value: local } });
    await userEvent.click(screen.getByRole('button', { name: 'Start run' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/exposures', expect.objectContaining({
      body: expect.stringContaining('"stop_at_ms":' + at_ms),
    }));
    const run = { ...captureRun({ stage: 'running' }), deadline: { at_ms, reason: 'Stop time' } };
    send({ type: 'exposure_run', run });
    expect(screen.getByText(/3 of 8 · Stop time/)).toBeVisible();
    send({ type: 'exposure_run', run: { ...run, stage: { stage: 'limited', reason: 'Stop time' } } });
    expect(screen.getAllByText('Ended · Stop time').length).toBeGreaterThan(0);
  });

  it('offers only supported actions and shows the pending operation in Next', async () => {
    const fetch = stubFetch([]);
    const run = captureRun({ stage: 'running' });
    run.request.center_on = m42;
    const cameraOnMount = { ...camera(null), looks_through: ['mount'] };
    open('/runs', [cameraOnMount, mount], null, [], [run]);
    const queue = within(screen.getByRole('region', { name: 'Next light' }));
    expect(queue.queryByText('Dither')).toBeNull();
    expect(queue.queryByText('Flip')).toBeNull();
    await userEvent.click(queue.getByRole('button', { name: 'Recenter' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/exposures/guide/action', expect.objectContaining({
      method: 'POST', body: JSON.stringify('recenter'),
    }));
    send({ type: 'exposure_run', run: { ...run, action_next: 'recenter' } });
    expect(screen.getByText(/^Recenter → #4/)).toBeVisible();
    await userEvent.click(queue.getByRole('button', { name: 'Remove recenter' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/exposures/guide/action', { method: 'DELETE' });
  });

  it('loads a saved sequence as a draft, flags a missing filter and updates without starting', async () => {
    const fetch = stubFetch([]);
    open('/runs', [camera(null)]);
    const { request } = captureRun({ stage: 'running' });
    const missing = { ...request, steps: [{ ...request.steps[0], filter: 'Ha' }], rounds: 3 };
    send({ type: 'sequences', sequences: [{ name: 'M 42', request: missing }] });
    await userEvent.click(screen.getByText('Saved sequences · 1'));
    await userEvent.selectOptions(screen.getByLabelText('Sequence'), 'M 42');
    await userEvent.click(screen.getByRole('button', { name: 'Load' }));
    expect(screen.getByText('Missing · Ha')).toBeVisible();
    expect(screen.getByRole('button', { name: 'Start run' })).toBeDisabled();
    await userEvent.selectOptions(screen.getByLabelText('Filter'), '');
    expect(screen.getByLabelText('Rounds')).toHaveValue(3);
    expect(screen.getByLabelText('Sequence name')).toHaveValue('M 42');
    await userEvent.click(screen.getByRole('button', { name: 'Update' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/sequences', expect.objectContaining({
      method: 'PUT', body: JSON.stringify({ name: 'M 42', request: { ...request, rounds: 3 } }),
    }));
    await userEvent.click(screen.getByRole('button', { name: 'Delete' }));
    await userEvent.click(screen.getByRole('button', { name: 'Confirm delete' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/sequences/M%2042', { method: 'DELETE' });
    expect(fetch).not.toHaveBeenCalledWith('api/v1/exposures', expect.anything());
  });

  it('controls a running sequence beside the image without switching cameras at completion', async () => {
    const fetch = stubFetch([]);
    const main = { ...camera(null, 'main'), looks_through: ['mount', 'focuser'] };
    open('/image', [main, camera(frame(4))], null, [], [captureRun({ stage: 'running' })]);
    const selected = () => screen.getByRole('combobox', { name: 'Camera' });
    expect(selected()).toHaveValue('guide');
    expect(screen.getByText('3 of 8 · 10 s exposure left')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Expose' })).toBeNull();
    await userEvent.click(screen.getByRole('button', { name: 'Pause' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/exposures/guide/pause', { method: 'POST' });
    send({ type: 'exposure_run', run: captureRun({ stage: 'pausing' }) });
    expect(screen.getByText('Pausing after this frame')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Test frame' })).toBeNull();
    send({ type: 'exposure_run', run: captureRun({ stage: 'paused', reason: null }) });
    expect(screen.getByRole('button', { name: 'Manual' })).toHaveAttribute('aria-pressed', 'true');
    expect(screen.getByLabelText('Save')).not.toBeChecked();
    await userEvent.click(screen.getByRole('button', { name: 'Test frame' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/devices/guide/commands',
      expect.objectContaining({ body: '{"command":"expose","seconds":2,"image_type":"light","save":false}' }));
    send({ type: 'device', device: { ...camera(frame(4)), running_since_ms: Date.now() - 1_000,
      running: { command: 'expose', seconds: 2, image_type: 'light', save: false } } });
    expect(screen.getByRole('button', { name: 'Resume' })).toBeDisabled();
    expect(screen.getByText('3 of 8 · 10 s exposure left')).toBeInTheDocument();
    send({ type: 'device', device: camera(frame(5)) });
    await userEvent.click(screen.getByRole('button', { name: 'Resume' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/exposures/guide/resume', { method: 'POST' });
    await userEvent.click(screen.getByRole('button', { name: 'End run' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/exposures/guide/end', { method: 'POST' });
    send({ type: 'exposure_run', run: captureRun({ stage: 'ended' }) });
    expect(screen.getByText('Ready')).toBeInTheDocument();
    expect(screen.queryByText('Ended early')).toBeNull();
    expect(selected()).toHaveValue('guide');
    expect(screen.getByRole('button', { name: 'Expose' })).toBeEnabled();
    await userEvent.click(screen.getByRole('button', { name: 'Sequence' }));
    expect(screen.getByRole('form', { name: 'New run' })).toBeInTheDocument();
    expect(selected()).toHaveValue('guide');
    await userEvent.selectOptions(selected(), 'main');
    await userEvent.click(screen.getByRole('button', { name: 'Manual' }));
    expect(selected()).toHaveValue('main');
    send({ type: 'exposure_run', run: captureRun({ stage: 'running' }) });
    expect(selected()).toHaveValue('main');
  });

  it('offers focus before the next light during an exposure, and shows the queued filter across rounds', async () => {
    const fetch = stubFetch([]);
    const user = userEvent.setup();
    const main = {
      ...camera(frame(4), 'main'), looks_through: ['focuser'],
      running: { command: 'expose', image_type: 'light', seconds: 30, save: true },
    } satisfies DeviceSummary;
    const run = {
      ...captureRun({ stage: 'running' }),
      request: {
        camera: 'main', rounds: 2, center_on: null, guide: null, flip: null,
        steps: [
          { filter: 'Ha', seconds: 60, count: 1, image_type: 'light' },
          { filter: 'L', seconds: 30, count: 1, image_type: 'light' },
        ],
      },
      taken: [1, 0],
    } satisfies ExposureRun;
    const previous = focusRun({ stage: 'focused', position: 5020, hfr: 2.1 });
    open('/run', [main, focuser], previous, [], [run]);
    expect(screen.getByText('Exposing · L, 30 s')).toBeInTheDocument();
    expect(screen.getByText('#3 · Ha, 60 s')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Focus now' })).toBeNull();
    await user.click(screen.getByRole('button', { name: 'Focus next' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/exposures/main/focus',
      expect.objectContaining({ method: 'POST', body: JSON.stringify(previous.request) }));
    send({ type: 'exposure_run', run: { ...run, focus_next: previous.request } });
    expect(screen.getByText('Autofocus → #3 · Ha, 60 s')).toBeInTheDocument();
    expect(screen.getByText('AF queued')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Focus next' })).toBeNull();
    await user.click(screen.getByRole('button', { name: 'Remove AF' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/exposures/main/focus', { method: 'DELETE' });
    send({ type: 'exposure_run', run: { ...run, taken: [2, 1] } });
    expect(screen.getByText('Finish run')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Focus next' })).toBeNull();
  });

  it('runs autofocus while paused, locks manual controls during the sweep and retains progress', async () => {
    const fetch = stubFetch([]);
    const main = { ...camera(frame(4), 'main'), looks_through: ['focuser'] };
    const paused = captureRun({ stage: 'paused', reason: null });
    const run = { ...paused, request: { ...paused.request, camera: 'main' } };
    const previous = focusRun({ stage: 'focused', position: 5020, hfr: 2.1 });
    open('/run', [main, focuser], previous, [], [run]);
    const user = userEvent.setup();
    await user.click(screen.getByText('AF settings'));
    const points = screen.getByLabelText('Points/side');
    await user.clear(points);
    await user.type(points, '2');
    expect(screen.getByRole('button', { name: 'Focus now' })).toBeDisabled();
    expect(screen.getByRole('button', { name: 'Focus next' })).toBeDisabled();
    await user.clear(points);
    await user.type(points, '5');
    await user.click(screen.getByLabelText('Save frames'));
    await user.click(screen.getByRole('button', { name: 'Focus now' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/autofocus',
      expect.objectContaining({ body: JSON.stringify({ ...previous.request, side: 5, save: false }) }));
    send({ type: 'device', device: { ...main, held_by: 'Autofocus' } });
    send({ type: 'autofocus', run: focusRun({ stage: 'measuring', position: 4950 }) });
    expect(screen.getByText('Autofocus · Measuring at 4950')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Resume' })).toBeDisabled();
    expect(screen.getByRole('button', { name: '+100' })).toBeDisabled();
    await user.click(screen.getByRole('button', { name: 'Cancel AF' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/autofocus/cancel', { method: 'POST' });
    send({ type: 'autofocus', run: focusRun({ stage: 'returning', reason: 'Cancelled' }) });
    expect(screen.getByRole('button', { name: 'Cancel AF' })).toBeDisabled();
    send({ type: 'autofocus', run: focusRun({ stage: 'cancelled', position: 5000 }) });
    send({ type: 'device', device: main });
    expect(screen.getByText('3 of 8 · 10 s exposure left')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Resume' })).toBeEnabled();
    send({ type: 'device', device: { ...focuser, state: { ...focuser.state, moving: true } } });
    expect(screen.getByRole('button', { name: 'Resume' })).toBeDisabled();
    expect(screen.getByRole('button', { name: 'Test frame' })).toBeDisabled();
  });

  it('counts down from the active exposure across updates and removes the clock at abort', () => {
    vi.useFakeTimers();
    try {
      stubFetch([]);
      const start = Date.now() - 45_000;
      const exposing = {
        ...camera(frame(1)),
        running: { command: 'expose', image_type: 'light', seconds: 120, save: true },
        running_since_ms: start,
      } satisfies DeviceSummary;
      const run = captureRun({ stage: 'running' });
      run.request.steps[0] = { ...run.request.steps[0], seconds: 120, count: 4 };
      open('/run', [exposing], null, [], [run]);
      const clock = () => screen.getByRole('timer', { name: 'Exposure left' });
      expect(clock()).toHaveTextContent('1:15 left');
      expect(screen.getByText('3 of 4 · 75 s exposure left')).toBeInTheDocument();
      // End leaves only the active frame's clock. Cancelling it brings the total back.
      send({ type: 'exposure_run', run: { ...run, stage: { stage: 'ending' } } });
      expect(clock()).toHaveTextContent('1:15 left');
      expect(screen.queryByText(/exposure left/)).toBeNull();
      send({ type: 'exposure_run', run });
      vi.setSystemTime(start + 90_000);
      act(() => vi.advanceTimersByTime(250));
      send({ type: 'device', device: { ...exposing, age_ms: 45000 } });
      expect(clock()).toHaveTextContent('30 s left');
      expect(screen.getByText('3 of 4 · 30 s exposure left')).toBeInTheDocument();
      send({ type: 'exposure_run', run: { ...run, stage: { stage: 'pausing' } } });
      expect(screen.getByText('3 of 4 · 30 s exposure left')).toBeInTheDocument();
      vi.setSystemTime(start + 120_000);
      act(() => vi.advanceTimersByTime(250));
      expect(clock()).toHaveTextContent('Finishing');
      expect(screen.getByRole('progressbar', { name: 'Frames taken' })).toHaveAttribute('value', '3');
      expect(screen.queryByText(/exposure left/)).toBeNull();
      send({ type: 'device', device: camera(frame(1)) });
      expect(screen.queryByRole('timer')).toBeNull();
      // A manual light while paused has its own clock and never advances this run.
      send({ type: 'exposure_run', run: { ...run, stage: { stage: 'paused', reason: null } } });
      send({ type: 'device', device: { ...exposing, running_since_ms: Date.now() } });
      act(() => vi.advanceTimersByTime(1_250));
      expect(clock()).toHaveTextContent('1:59 left');
      expect(screen.getByText('3 of 4 · 2 min exposure left')).toBeInTheDocument();
    } finally {
      vi.useRealTimers();
    }
  });

  it('identifies a pending pause during a queued autofocus sweep', () => {
    stubFetch([]);
    const main = { ...camera(frame(4), 'main'), looks_through: ['focuser'] };
    const run = captureRun({ stage: 'pausing' });
    const focusing = { ...focusRun({ stage: 'starting' }), reason: { reason: 'requested' } } as const;
    open('/run', [main, focuser], focusing, [], [{ ...run, request: { ...run.request, camera: 'main' } }]);
    expect(screen.getByText('Pausing after focus')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Cancel pause' })).toBeEnabled();
    expect(screen.queryByRole('button', { name: 'Resume' })).toBeNull();
  });

  it('takes an unsaved test from the editor without starting or changing the sequence', async () => {
    const fetch = stubFetch([]);
    const main = camera(null, 'main');
    open('/run', [main]);
    const user = userEvent.setup();
    await user.clear(screen.getByLabelText('Seconds'));
    await user.type(screen.getByLabelText('Seconds'), '120');
    await user.click(screen.getByRole('button', { name: 'Test frame' }));
    const command = { command: 'expose', seconds: 2, image_type: 'light', save: false };
    expect(fetch).toHaveBeenLastCalledWith('api/v1/devices/main/commands',
      expect.objectContaining({ body: JSON.stringify(command) }));
    send({ type: 'device', device: { ...main, running: command } });
    expect(screen.getByRole('button', { name: 'Abort' })).toBeEnabled();
    expect(screen.getByRole('button', { name: 'Start run' })).toBeDisabled();
    send({ type: 'device', device: camera({ ...frame(1), file: null }, 'main') });
    expect(screen.getByText('Unsaved')).toBeInTheDocument();
    expect(screen.getByLabelText('Seconds')).toHaveValue(120);
    expect(screen.getByRole('button', { name: 'Start run' })).toBeEnabled();
  });

  it('keeps draft steps across Manual, Setup and camera switches until a new run starts', async () => {
    stubFetch([]);
    open('/run/guide', [camera(null), camera(null, 'main')]);
    const user = userEvent.setup();
    const frames = () => screen.getByLabelText('Frames');
    await user.clear(frames());
    await user.type(frames(), '12');
    const seconds = screen.getByLabelText('Seconds');
    await user.clear(seconds);
    expect(screen.getByText('Edit step')).toBeInTheDocument();
    await user.type(seconds, '135');
    expect(screen.getByText('#1 · Light, 135 s')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Manual' }));
    expect(screen.queryByText('#1 · Light, 135 s')).toBeNull();
    await user.click(screen.getByRole('button', { name: 'Sequence' }));
    expect(frames()).toHaveValue(12);
    await user.selectOptions(screen.getByLabelText('Camera'), 'main');
    expect(frames()).toHaveValue(10);
    await user.selectOptions(screen.getByLabelText('Camera'), 'guide');
    expect(frames()).toHaveValue(12);
    await user.click(screen.getByRole('link', { name: 'Setup' }));
    await user.click(screen.getByRole('link', { name: 'Run' }));
    await user.selectOptions(screen.getByLabelText('Camera'), 'guide');
    expect(frames()).toHaveValue(12);
    send({ type: 'exposure_run', run: captureRun({ stage: 'ended' }) });
    expect(frames()).toHaveValue(8);
    expect(screen.getByText('Saved')).toBeVisible();
    expect(screen.getByText('3 frames')).toBeVisible();
    expect(screen.queryByText('#1 · Light, 2 s')).toBeNull();
    await user.clear(frames());
    expect(screen.getByText('Next')).toBeVisible();
    expect(screen.getByText('Edit step')).toBeVisible();
    await user.type(frames(), '10001');
    expect(screen.getByRole('button', { name: 'Start run' })).toBeDisabled();
    expect(screen.getByText('10,000 frames max')).toBeInTheDocument();
  });

  it('shows equipment in the selected optical path and respects focuser limits', async () => {
    const fetch = stubFetch([]);
    const main = { ...camera(null, 'main'), looks_through: ['focuser', 'wheel'] };
    const wheel: DeviceSummary = {
      ...focuser, id: 'wheel', name: 'Wheel', class: 'filter_wheel',
      state: { class: 'filter_wheel', slots: ['L', 'Ha'], current: 0, moving: false },
    };
    open('/image', [camera(null), main, wheel, focuser, { ...focuser, id: 'other', name: 'Other' }]);
    expect(screen.getByLabelText('Camera')).toHaveValue('main');
    expect(screen.queryByText(/Other/)).toBeNull();
    await userEvent.click(screen.getByRole('button', { name: 'Ha' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/devices/wheel/commands',
      expect.objectContaining({ body: '{"command":"select_filter","slot":1}' }));
    await userEvent.click(screen.getByRole('button', { name: '+100' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/devices/focuser/commands',
      expect.objectContaining({ body: '{"command":"move_focuser","position":5100}' }));
    send({ type: 'device', device: { ...focuser, state: { ...focuser.state, position: 9950 } } });
    expect(screen.getByRole('button', { name: '+100' })).toBeDisabled();
    await userEvent.type(screen.getByLabelText('Position'), '10001');
    expect(screen.getByText('Enter 0–10000')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Move' })).toBeDisabled();
    send({ type: 'device', device: { ...main, running: { command: 'expose', seconds: 60, image_type: 'light', save: true } } });
    expect(screen.getByRole('button', { name: 'Ha' })).toBeDisabled();
    expect(screen.getByRole('button', { name: '−100' })).toBeDisabled();
    await userEvent.selectOptions(screen.getByLabelText('Camera'), 'guide');
    expect(screen.queryByLabelText('Position')).toBeNull();
    expect(screen.queryByText('Equipment')).toBeNull();
  });

  it('keeps the selected camera visible until its first reading', () => {
    stubFetch([]);
    const device = camera(null, 'main');
    open('/image/main', [camera(null), { ...device, state: null, connection: { state: 'connecting' } }]);
    expect(screen.getByLabelText('Camera')).toHaveValue('main');
    expect(screen.getByText('Waiting for camera')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Expose' })).toBeNull();
    send({ type: 'device', device });
    expect(screen.getByRole('button', { name: 'Expose' })).toBeEnabled();
  });

  it('keeps the live run and equipment read-only for viewers', async () => {
    stubDaemon({ accounts: true, name: 'vic', role: 'view' });
    open('/image', [{ ...camera(null), looks_through: ['focuser'] }, focuser], null, [],
      [captureRun({ stage: 'running' })]);
    expect(await screen.findByText('View only')).toBeInTheDocument();
    expect(screen.getByRole('progressbar', { name: 'Frames taken' })).toBeInTheDocument();
    expect(screen.getByText(/EAF · 5000/)).toBeInTheDocument();
    for (const name of ['Expose', 'Pause', 'End run', 'Abort', '+100']) {
      expect(screen.queryByRole('button', { name })).toBeNull();
    }
  });

  it('saves a frame unless told not to, and names its file', async () => {
    const fetch = stubFetch([]);
    const sent = () => JSON.parse(String(fetch.mock.lastCall?.[1]?.body)) as unknown;
    open('/image', [camera(frame(1))]);
    expect(screen.getByText('Not saved')).toBeInTheDocument();
    await userEvent.click(screen.getByRole('button', { name: 'Expose' }));
    expect(sent()).toEqual({ command: 'expose', seconds: 2, image_type: 'light', save: true });
    await userEvent.selectOptions(screen.getByLabelText('Type'), 'Dark');
    await userEvent.click(screen.getByRole('checkbox', { name: 'Save' }));
    await userEvent.click(screen.getByRole('button', { name: 'Expose' }));
    expect(sent()).toEqual({ command: 'expose', seconds: 2, image_type: 'dark', save: false });

    send({ type: 'device', device: camera(frame(2, { file: '2026-12-21/LIGHT/one.fits' })) });
    expect(screen.getByText('one.fits')).toBeInTheDocument();
    expect(screen.queryByText('Not saved')).toBeNull();
  });

  it('says an exposure was aborted without calling it an error', async () => {
    const fetch = stubFetch([]);
    open('/image', [camera(null)]);
    fetch.mockResolvedValue({
      json: () =>
        Promise.resolve({ success: false, data: null, error: 'The exposure was aborted', code: 'aborted' } as never),
    });
    await userEvent.click(screen.getByRole('button', { name: 'Expose' }));
    expect(screen.getByText('The exposure was aborted')).toHaveAttribute('role', 'status');
    expect(screen.queryByRole('alert')).toBeNull();
  });

  const NO_SETUP: Setup = {
    simulate: false,
    mount: null,
    main_camera: null,
    guide_camera: null,
    focuser: null,
    filter_wheel: null,
  };

  /** A daemon whose equipment may be changed, as `state` says. */
  function stubSetup(state: Partial<SetupState> = {}, role: Session['role'] = 'configure', profiles: {name: string; setup: Setup}[] = []) {
    const found = {
      cameras: [{ model: 'ZWO ASI2600MM Pro', direct_usb: true }],
      focusers: ['0A0B'],
      filter_wheels: [],
      serial_ports: [{ port: 'COM4', what: 'iOptron' }],
      problems: ['The ZWO SDK is not at C:\\asi.dll'],
    };
    const answers: Record<string, unknown> = {
      'api/v1/session': { accounts: false, name: null, role },
      'api/v1/setup': { setup: NO_SETUP, fixed: null, problem: null, ...state },
      'api/v1/setup/profiles': { revision: 7, profiles },
      'api/v1/setup/search': found,
      'api/v1/setup/dialog': true,
      'api/v1/setup/discover': [
        { class: 'camera', name: 'Scope camera', driver: { via: 'alpaca', device: { address: 'scope:11111', number: 2 } } },
        { class: 'focuser', name: 'Other device', driver: { via: 'alpaca', device: { address: 'scope:11111', number: 3 } } },
      ],
    };
    const fetch = vi.fn((url: string, init?: RequestInit) => {
      const via = url.endsWith('/setup/discover') && JSON.parse(init!.body as string).via;
      const data = via === 'ascom' ? [64, 32].map((bits) => ({
        class: 'camera', name: 'Simulator', driver: { via: 'ascom', device: { prog_id: 'ASCOM.Simulator.Camera', bits } },
      })) : via === 'indi' ? [
        { class: 'camera', name: 'CCD Simulator', driver: { via: 'indi', address: 'scope:7624', device: 'CCD Simulator' } },
        { class: 'focuser', name: 'Other device', driver: { via: 'indi', address: 'scope:7624', device: 'Other device' } },
      ] : answers[url] ?? [];
      return Promise.resolve({ json: () => Promise.resolve({ success: true, data, error: null }) });
    });
    vi.stubGlobal('fetch', fetch);
    return fetch;
  }

  it('selects a local camera, opens its Windows dialog and keeps the chosen host', async () => {
    const user = userEvent.setup();
    const fetch = stubSetup({ ascom: true });
    open('/setup', []);
    await user.click(await screen.findByLabelText('Main camera'));
    await user.selectOptions(await screen.findByLabelText('Main camera driver'), 'ascom');
    const group = within(screen.getByRole('group', { name: 'Main camera connection' }));
    expect(group.queryByLabelText('Main camera address')).toBeNull();
    await user.click(group.getByRole('button', { name: 'Find' }));
    await user.click(await group.findByRole('button', { name: /Simulator.*32-bit/ }));
    await user.click(group.getByRole('button', { name: 'Driver setup' }));
    const device = { prog_id: 'ASCOM.Simulator.Camera', bits: 32 };
    const post = fetch.mock.calls.find(([url]) => url.endsWith('setup/dialog'))!;
    expect(JSON.parse(post[1]!.body as string)).toEqual({ class: 'camera', device });
    await user.click(screen.getByRole('button', { name: 'Save & connect' }));
    const put = fetch.mock.calls.find(([, init]) => init?.method === 'PUT')!;
    expect(JSON.parse(put[1]!.body as string).main_camera).toEqual({
      model: 'Simulator', driver: { via: 'ascom', device }, serial: null, direct_usb: false,
    });
  });

  it('finds INDI cameras on the requested server and permits a manual wheel', async () => {
    const user = userEvent.setup();
    const fetch = stubSetup({ setup: { ...NO_SETUP, main_camera: { model: 'ASI', serial: '123', direct_usb: true } } });
    open('/setup', []);
    await user.selectOptions(await screen.findByLabelText('Main camera driver'), 'indi');
    expect(screen.queryByRole('option', { name: 'ASCOM' })).toBeNull();
    expect(screen.queryByLabelText('Main camera number')).toBeNull();
    const find = within(screen.getByRole('group', { name: 'Main camera connection' })).getByRole('button', { name: 'Find' });
    expect(find).toBeDisabled();
    await user.type(screen.getByLabelText('Main camera address'), 'scope:7624');
    await user.click(find);
    const scan = fetch.mock.calls.find(([url]) => url.endsWith('setup/discover'))!;
    expect(JSON.parse(scan[1]!.body as string)).toEqual({ via: 'indi', address: 'scope:7624' });
    expect(screen.queryByText('Other device')).toBeNull();
    await user.click(await screen.findByRole('button', { name: /CCD Simulator/ }));
    expect(screen.getByLabelText('Main camera device')).toHaveValue('CCD Simulator');
    await user.click(screen.getByLabelText('Filter wheel'));
    await user.selectOptions(screen.getByLabelText('Wheel driver'), 'indi');
    await user.type(screen.getByLabelText('Wheel address'), 'remote:7624');
    await user.type(screen.getByLabelText('Wheel device'), 'Wheel & filters');
    await user.click(screen.getByRole('button', { name: 'Save & connect' }));
    const sent = fetch.mock.calls.find(([, init]) => init?.method === 'PUT')!;
    expect(JSON.parse(sent[1]!.body as string)).toEqual({
      ...NO_SETUP,
      main_camera: { driver: { via: 'indi', address: 'scope:7624', device: 'CCD Simulator' }, model: 'CCD Simulator', serial: null, direct_usb: false },
      filter_wheel: { driver: { via: 'indi', address: 'remote:7624', device: 'Wheel & filters' }, filters: [], serial: null },
    });
  });

  it('uses discovered or manual Alpaca devices without mixing in native selectors', async () => {
    const user = userEvent.setup();
    const fetch = stubSetup({ setup: { ...NO_SETUP, main_camera: { model: 'ASI', serial: '123', direct_usb: true } } });
    open('/setup', []);
    await user.selectOptions(await screen.findByLabelText('Main camera driver'), 'alpaca');
    expect(screen.queryByLabelText('Main camera serial')).toBeNull();
    await user.click(screen.getByRole('button', { name: 'Scan LAN' }));
    const scan = fetch.mock.calls.find(([url]) => url.endsWith('setup/discover'))!;
    expect(JSON.parse(scan[1]!.body as string)).toEqual({ via: 'alpaca', address: null });
    expect(screen.queryByText('Other device')).toBeNull();
    await user.click(await screen.findByRole('button', { name: /Scope camera/ }));
    expect(screen.getByLabelText('Main camera address')).toHaveValue('scope:11111');
    expect(screen.getByLabelText('Main camera number')).toHaveValue(2);
    await user.click(screen.getByLabelText('Filter wheel'));
    await user.selectOptions(screen.getByLabelText('Wheel driver'), 'alpaca');
    await user.type(screen.getByLabelText('Wheel address'), 'wheel:9999');
    await user.click(screen.getByRole('button', { name: 'Save & connect' }));
    const sent = fetch.mock.calls.find(([, init]) => init?.method === 'PUT')!;
    expect(JSON.parse(sent[1]!.body as string)).toEqual({
      ...NO_SETUP,
      main_camera: { driver: { via: 'alpaca', device: { address: 'scope:11111', number: 2 } },
        model: 'Scope camera', serial: null, direct_usb: false },
      filter_wheel: { driver: { via: 'alpaca', device: { address: 'wheel:9999', number: 0 } }, serial: null, filters: [] },
    });
  });

  it('sets up a rig from what the search finds', async () => {
    const user = userEvent.setup();
    const fetch = stubSetup();
    open('/devices', []);
    await user.click(await screen.findByRole('link', { name: 'Set up' }));
    await user.click(await screen.findByRole('button', { name: 'Scan USB' }));
    expect(await screen.findByText('Serial ports: COM4 (iOptron)')).toBeInTheDocument();
    expect(screen.getByText(/The ZWO SDK is not at/)).toBeInTheDocument();

    await user.click(screen.getByLabelText('Main camera'));
    await user.type(screen.getByLabelText('Main camera model'), 'ZWO ASI2600MM Pro');
    expect(screen.getByLabelText(/Direct USB/)).toBeChecked();
    await user.click(screen.getByLabelText('Mount'));
    await user.selectOptions(screen.getByLabelText('Make'), 'ioptron');
    await user.type(screen.getByLabelText('Port'), 'COM4');
    await user.type(screen.getByLabelText('Latitude (°)'), '40.1');
    await user.click(screen.getByRole('button', { name: 'Save & connect' }));
    expect(screen.getByRole('alert')).toHaveTextContent('The longitude is a number from -180 to 180.');

    await user.type(screen.getByLabelText('Longitude (°)'), '-75.2');
    await user.click(screen.getByRole('button', { name: 'Save & connect' }));
    expect(await screen.findByText('No devices')).toBeInTheDocument();
    const sent = fetch.mock.calls.find(([, init]) => init?.method === 'PUT')!;
    expect(sent[0]).toBe('api/v1/setup');
    expect(JSON.parse(sent[1]!.body as string)).toEqual({
      ...NO_SETUP,
      mount: {
        make: 'ioptron',
        connection: { by: 'serial', port: 'COM4', baud: null },
        latitude: 40.1,
        longitude: -75.2,
        stop_after_minutes: 5,
      },
      main_camera: { model: 'ZWO ASI2600MM Pro', serial: null, direct_usb: true },
    });
  });

  it('compares drivers, restores a draft after editing and requires a separate switch', async () => {
    const user = userEvent.setup();
    const saved: Setup = {
      ...NO_SETUP,
      main_camera: { model: 'Mono', serial: null, direct_usb: false,
        driver: { via: 'indi', device: 'CCD', address: 'field:7624' } },
      guide_camera: { model: 'Guide', serial: null, direct_usb: false,
        driver: { via: 'ascom', device: { prog_id: 'ASCOM.Guide.Camera', bits: 64 } } },
      focuser: { serial: null, overshoot: 40, approach: 'outward',
        driver: { via: 'alpaca', device: { address: 'rig:1122', number: 5 } } },
    };
    const fetch = stubSetup({}, 'configure', [{ name: 'Field', setup: saved }]);
    open('/setup', []);
    const panel = within(await screen.findByRole('region', { name: 'Saved setups' }));
    await user.selectOptions(screen.getByRole('combobox', { name: 'Rig' }), 'simulated');
    await user.selectOptions(panel.getByLabelText('Saved setup'), 'Field');
    const changes = panel.getByRole('table');
    expect(changes).toHaveTextContent('INDI · field:7624 · CCD');
    expect(changes).toHaveTextContent('ASCOM.Guide.Camera · 64-bit');
    expect(changes).toHaveTextContent('Alpaca · rig:1122 · #5');
    await user.click(panel.getByRole('button', { name: 'Edit' }));
    expect(screen.getByRole('combobox', { name: 'Rig' })).toHaveValue('real');
    await user.click(panel.getByRole('button', { name: 'Cancel' }));
    expect(screen.getByRole('combobox', { name: 'Rig' })).toHaveValue('simulated');
    await user.click(panel.getByRole('button', { name: 'Switch' }));
    expect(panel.getByText('Unsaved edits will be lost.')).toBeVisible();
    expect(fetch.mock.calls.some(([, init]) => init?.method === 'POST')).toBe(false);
    await user.click(panel.getByRole('button', { name: 'Switch rig' }));
    const sent = fetch.mock.calls.find(([url]) => url.endsWith('setup/switch'))!;
    expect(JSON.parse(sent[1]!.body as string)).toEqual({ name: 'Field', revision: 7, current: NO_SETUP, saved });
  });

  it('says why the equipment cannot be changed, and what is wrong with it', async () => {
    stubSetup({ fixed: 'It is on the command line', problem: 'regain-device is missing' });
    open('/setup', []);
    expect(await screen.findByText('It is on the command line.')).toBeInTheDocument();
    expect(screen.getByRole('alert')).toHaveTextContent('regain-device is missing');
    expect(screen.getByRole('button', { name: 'Save & connect' })).toBeDisabled();
    expect(screen.queryByRole('region', { name: 'Saved setups' })).toBeNull();
  });

  it('offers no change of the equipment to who may not make one', async () => {
    stubSetup({}, 'operate');
    open('/devices', []);
    expect(await screen.findByText('No devices')).toBeInTheDocument();
    expect(screen.queryByRole('link', { name: 'Set up' })).toBeNull();
  });

  const goal = (id: string, target: string, filter: string) => ({
    id,
    project: 'Autumn',
    target,
    ra_hours: 0.7123,
    dec_degrees: 41.2688,
    moves: false,
    filter,
    seconds: 300,
    gain: null,
    offset: null,
    wanted: 20,
    accepted: 4,
    pending: 1,
    problem: null,
  });
  const planSettings: DirectorSettings = {
    camera: null,
    filter: null,
    gain: 100,
    offset: null,
    guide: null,
    flip: null,
    center_seconds: 5,
    sun_below_degrees: 12,
    park: true,
    resume: true,
    upload: true,
  };
  const director = (change: Partial<DirectorState> = {}): DirectorState => ({
    link: {
      address: 'http://guard.lan:3000',
      in_the_open: true,
      reached_at_ms: 1_700_000_000_000,
      problem: null,
      report: { standing: 'taken' },
    },
    settings: planSettings,
    camera: 'main',
    run: null,
    uploads: { waiting: 0, sent: 0, refused: 0, problem: null },
    plan: {
      revision: 'r1',
      issued_at_ms: 1_700_000_000_000,
      expires_at_ms: 1_700_086_400_000,
      goals: [goal('a', 'M 31', 'L'), goal('b', 'M 33', 'Ha'), goal('c', 'M 31', 'Ha')],
      left_out: ["Autumn: template 'X' needs a filter the rig does not have"],
    },
    no_plan: null,
    ...change,
  });
  const role = (role: Session['role']) => ({ accounts: false, name: null, role });

  it('explains a choice that moonlight decided', async () => {
    open('/plan', [camera(null)]);
    const report = (choice?: string) => send({ type: 'director', director: director({
      run: { started_at_ms: 1, taken: 1, stage: { stage: 'working', step: 'exposing' }, frame: null, choice },
    }) });
    report('Moonlight costs 5.1× for OIII now, over its limit of 3.0×. Taking Ha at 2.8×');
    expect(await screen.findByText(/^Moonlight costs 5\.1× for OIII now/)).toBeInTheDocument();
    report();
    expect(screen.queryByText('Why')).toBeNull();
  });

  it('searches plan alerts and opens the correct camera history', async () => {
    stubDaemon(role('view'));
    open('/journal?view=alerts', [camera(null), camera(null, 'main')]);
    await screen.findByText('View only');
    const report = (stage: PlanStage) => send({ type: 'director', director: director({
      run: { started_at_ms: 27, taken: 3, stage, frame: null, target: { id: 'a', name: 'M 31' } },
    }) });
    report({ stage: 'working', step: 'exposing' });
    report({ stage: 'paused', reason: 'Check cooler' });
    report({ stage: 'paused', reason: 'Check cooler' });
    report({ stage: 'done', reason: 'All frames accepted' });
    const feed = within(await screen.findByRole('list', { name: 'Live alerts' }));
    expect(feed.getAllByRole('listitem')).toHaveLength(2);
    expect(feed.getByRole('link', { name: 'Review frames' })).toHaveAttribute('href', '/run/main?history=1');
    await userEvent.type(screen.getByRole('searchbox'), '31 cooler');
    expect(feed.getAllByRole('listitem')).toHaveLength(1);
    expect(screen.getByText('1 shown')).toBeInTheDocument();
    expect(feed.getByText('Plan paused')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Clear alerts' })).toBeNull();
  });

  it('ties a planned skip to the displayed target and allows a pending skip to be withdrawn', async () => {
    const user = userEvent.setup();
    const fetch = stubFetch(role('operate'));
    const main = { ...camera(frame(1), 'main'), looks_through: ['mount', 'focuser'] };
    open('/runs', [main, mount, focuser]);
    const target = { id: 'target-a', name: 'M 31' };
    const skip = { action: 'skip_target' as const, target_id: target.id };
    const update = (queued = false) => send({ type: 'director', director: director({
      run: {
        started_at_ms: 1, taken: 1, stage: { stage: 'working', step: 'exposing' },
        frame: { goal_id: 'a', target: target.name, filter: 'Ha', seconds: 120 }, target,
        action_next: queued ? skip : undefined,
      },
    }) });
    update();
    const button = (name: string) => screen.getByRole('button', { name });
    const skipButton = await screen.findByRole('button', { name: 'Skip target' });
    expect(skipButton).toHaveAttribute('title', 'Skip M 31 once');
    expect(screen.queryByRole('button', { name: 'Dither' })).toBeNull();
    expect(button('Recenter')).toBeEnabled();
    await user.click(skipButton);
    expect(fetch).toHaveBeenLastCalledWith('api/v1/director/action',
      expect.objectContaining({ method: 'POST', body: JSON.stringify(skip) }));
    update(true);
    expect(screen.getByText('Skip target → Next light')).toBeVisible();
    await user.click(button('Cancel skip'));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/director/action', { method: 'DELETE' });
    update();
    await user.click(button('Recenter'));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/director/action',
      expect.objectContaining({ method: 'POST', body: JSON.stringify({ action: 'recenter' }) }));
  });

  it('keeps managed plan interventions on Run and manual exposures out of progress', async () => {
    const user = userEvent.setup();
    const fetch = stubFetch(role('operate'));
    const main = { ...camera(frame(1), 'main'), looks_through: ['mount', 'focuser'] };
    open('/runs', [main, mount, focuser]);
    const focus = { camera: 'main', seconds: 2, step: 100, side: 4, save: false };
    const update = (stage: PlanStage, queued = false) => send({ type: 'director', director: director({
      run: { started_at_ms: 1, taken: 3, stage, frame: null, focus_next: queued ? focus : undefined },
    }) });
    update({ stage: 'working', step: 'exposing' });
    const button = (name: string) => screen.getByRole('button', { name });
    await user.click(await screen.findByRole('button', { name: 'Focus next' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/director/focus', expect.objectContaining({ method: 'POST' }));
    update({ stage: 'working', step: 'exposing' }, true);
    expect(screen.getByText('Autofocus → Next light')).toBeVisible();
    await user.click(button('Pause'));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/director/pause', { method: 'POST' });
    update({ stage: 'pausing' }, true);
    expect(button('Pausing')).toBeDisabled();
    expect(screen.queryByRole('button', { name: 'Test frame' })).toBeNull();
    update({ stage: 'paused', reason: null }, true);
    expect(button('Manual')).toHaveAttribute('aria-pressed', 'true');
    expect(button('Focus now')).toBeEnabled();
    expect(screen.queryByRole('button', { name: 'Start run' })).toBeNull();
    await user.click(button('Test frame'));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/devices/main/commands',
      expect.objectContaining({ body: '{"command":"expose","seconds":2,"image_type":"light","save":false}' }));
    await user.click(button('Remove AF'));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/director/focus', { method: 'DELETE' });
    update({ stage: 'paused', reason: null });
    await user.click(button('Plan'));
    expect(screen.getByText(/^3 since/)).toBeVisible();
    await user.click(button('Resume'));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/director/resume', { method: 'POST' });
  });

  it('pairs with a PSF Guard and shows its plan by target', async () => {
    const user = userEvent.setup();
    const fetch = stubFetch(role('configure'));
    open('/plan', []);
    const pairing = { link: null, plan: null, camera: null };
    send({ type: 'director', director: director(pairing) });
    await user.type(await screen.findByLabelText('Guard address'), 'guard.lan:3000');
    expect(screen.getByRole('button', { name: 'Pair' })).toBeDisabled();
    await user.type(screen.getByLabelText('Pairing code'), 'a code');
    await user.click(screen.getByRole('button', { name: 'Pair' }));
    const [url, sent] = fetch.mock.calls[fetch.mock.calls.length - 1];
    expect(url).toBe('api/v1/director/pair');
    expect(JSON.parse(sent!.body as string)).toEqual({ address: 'guard.lan:3000', code: 'a code' });

    send({ type: 'director', director: director() });
    const plan = screen.getByRole('region', { name: 'The plan' });
    expect(within(plan).getAllByRole('heading').map((h) => h.textContent)).toEqual(['M 31', 'M 33']);
    const [first] = within(plan).getAllByRole('table');
    expect(within(first).getAllByRole('row').map((r) => r.textContent)).toEqual([
      'FramesAccepted',
      'L, 5 min4 of 20, 1 pending',
      'Ha, 5 min4 of 20, 1 pending',
    ]);
    expect(within(plan).getByText(/needs a filter the rig does not have/)).toBeInTheDocument();
    expect(screen.getByText(/Unencrypted connection/)).toBeInTheDocument();
  });

  it('requires monitoring and explicit approval for nightly starts', async () => {
    const user = userEvent.setup();
    const fetch = stubDaemon(role('configure'));
    open('/plan', []);
    send({ type: 'director', director: director() });
    send({ type: 'safety', safety: safety({ is: 'unwatched' }) });
    const panel = within(await screen.findByRole('region', { name: 'Nightly starts' }));
    await user.click(panel.getByRole('button', { name: 'Schedule' }));
    expect(panel.getByText('Enable nightly')).toBeDisabled();
    expect(panel.getByText('Enable monitoring')).toHaveAttribute('href', '/safety');
    send({ type: 'safety', safety: safety({ is: 'safe' }, [weather()]) });
    expect(panel.getByText(/move unattended/)).toBeInTheDocument();
    expect(fetch.mock.calls.some(([p]) => p.endsWith('/nightly'))).toBe(false);
    await user.click(panel.getByText('Enable nightly'));
    const enable = fetch.mock.calls.find(([p]) => p.endsWith('/nightly'));
    expect(JSON.parse(enable![1]!.body as string)).toEqual({ action: 'enable' });
  });

  it('controls future starts on Run while keeping the active light and its controls in view', async () => {
    const user = userEvent.setup();
    const fetch = stubFetch(role('operate'));
    open('/runs', [camera(frame(1), 'main')]);
    const nights = { id: 'first', next_start_ms: 1_800_000_000_000, dawn_ms: 1_800_040_000_000,
      suspended: false, last_start_ms: null, reason: null };
    const plan = director({ nightly: nights, run: { started_at_ms: 1, taken: 1, stage: { stage: 'working', step: 'exposing' },
      frame: { goal_id: 'a', target: 'M 31', filter: 'Ha', seconds: 120 } } });
    send({ type: 'director', director: plan });
    const panel = () => within(screen.getByRole('region', { name: 'Nightly starts' }));
    const posts = () => fetch.mock.calls.filter(([p]) => p.endsWith('/nightly')).map(([, i]) => JSON.parse(i!.body as string));
    await screen.findByText('Next start');
    expect(screen.getByRole('button', { name: 'Pause' })).toBeEnabled();
    await user.click(panel().getByText('Suspend'));
    expect(posts()).toEqual([{ action: 'suspend', id: 'first' }]);
    send({ type: 'director', director: { ...plan, nightly: { ...nights, id: 'second', suspended: true, next_start_ms: null } } });
    expect(panel().getByText('Suspended')).toBeInTheDocument();
    expect(panel().queryByText('Resume nightly')).toBeNull();
    await user.click(panel().getByText('Cancel schedule'));
    expect(posts()).toHaveLength(1);
    await user.click(panel().getByText('Remove schedule'));
    expect(posts()[1]).toEqual({ action: 'cancel', id: 'second' });
    expect(fetch.mock.calls.some(([p]) => p.endsWith('/director/stop'))).toBe(false);
  });

  it('keeps Live off until a local configurator saves a grant', async () => {
    const user = userEvent.setup();
    const fetch = stubDaemon(role('configure'));
    open('/plan', []);
    send({ type: 'director', director: director() });
    const panel = await screen.findByText('Live access');
    expect(fetch.mock.calls.some(([path]) => path === 'api/v1/live')).toBe(false);
    const access = { client_id: 'paired', users: [{ username: 'ada', role: 'view' }] };
    const status = { access, url: 'https://guard.test/capture/rigs/id/', connected: true, problem: null };
    fetch.mockResolvedValue({ json: async () => ({ success: true, data: status, error: null }) });
    await user.click(panel);
    const form = within(await screen.findByRole('form', { name: 'Live access' }));
    expect(form.getByRole('link', { name: 'Open Live' })).toHaveAttribute('href', status.url);
    await user.click(form.getByText('Add user'));
    const save = form.getByText('Save');
    expect(save).toBeDisabled();
    await user.type(form.getAllByLabelText('Guard user')[1], 'ada');
    expect(save).toBeDisabled();
    expect(form.getByRole('alert')).toHaveTextContent('Duplicate name');
    await user.click(form.getByText('Reset'));
    await user.click(form.getByText('Remove'));
    expect(form.getByText('Saving turns Live off.')).toBeInTheDocument();
    await user.click(form.getByText('Save'));
    const update = fetch.mock.calls.find(([, init]) => init?.method === 'PUT');
    expect(update?.[0]).toBe('api/v1/live');
    expect(JSON.parse(update![1]!.body as string)).toEqual({ client_id: access.client_id, users: [] });
  });

  it('changes only the Guard transfer limit and clears it without editing the plan', async () => {
    const user = userEvent.setup();
    const fetch = stubFetch(role('configure'));
    open('/plan', []);
    send({ type: 'director', director: director() });
    const input = await screen.findByRole('spinbutton', { name: 'Upload limit' });
    expect(input).toHaveAttribute('placeholder', 'Unlimited');
    await user.type(input, '0.5');
    expect(screen.getByRole('button', { name: 'Set limit' })).toBeDisabled();
    await user.clear(input);
    await user.type(input, '512');
    await user.click(screen.getByRole('button', { name: 'Set limit' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/director/upload-limit', expect.objectContaining({
      method: 'PUT', body: JSON.stringify({ kib_per_second: 512 }),
    }));
    send({ type: 'director', director: director({ uploads: { ...director().uploads, limit_kib_s: 512 } }) });
    await user.click(screen.getByRole('button', { name: 'No limit' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/director/upload-limit', expect.objectContaining({
      method: 'PUT', body: JSON.stringify({ kib_per_second: 0 }),
    }));
  });

  it('keeps Guard uploads until a separate confirmation and handles a lost removal reply', async () => {
    const user = userEvent.setup();
    const policy = { keep_days: null as null | number, entries: [] };
    const item = { issued: 31, file: 'night/LIGHT/31.fits', bytes: 16384, uploaded_at_ms: 1700000000000, problem: null };
    const interrupted = { issued: 31, ticket: 'attempt', at_ms: 1701000000000 };
    const sent: unknown[] = [];
    let pending = false;
    const answer = (data: unknown) => ({ json: async () => ({ success: true, data }) });
    vi.stubGlobal('fetch', vi.fn(async (url: string, init?: RequestInit) => {
      if (url === 'api/v1/session') return answer(role('configure'));
      if (url !== 'api/v1/storage') return answer([]);
      if (!init?.body) return answer({ ...policy, interrupted: pending ? interrupted : null });
      const command = JSON.parse(String(init.body));
      sent.push(command);
      if (command.action === 'policy') policy.keep_days = command.days;
      if (command.action === 'review') return answer({ ...policy, review: 'once',
        entries: [item, { ...item, issued: 32, problem: 'File changed' }] });
      if (command.action === 'remove') {
        pending = true;
        throw new Error('lost reply');
      }
      if (command.action === 'recheck') return answer({ ...policy, outcome: 'kept' });
      return answer(policy);
    }));
    open('/plan', []);
    send({ type: 'director', director: director() });
    await user.click(await screen.findByText('Local copies'));
    const keep = await screen.findByRole('combobox', { name: 'Keep' });
    expect(keep).toHaveValue('0');
    expect(sent).toHaveLength(0);
    await user.selectOptions(keep, '30');
    await user.click(await screen.findByRole('button', { name: 'Review' }));
    expect(await screen.findByRole('checkbox', { name: 'Select #32' })).toBeDisabled();
    await user.click(screen.getByRole('button', { name: 'Select all' }));
    await user.click(screen.getByRole('button', { name: 'Remove selected' }));
    expect(screen.getByRole('heading', { name: 'Remove 1 frame · 16 KiB?' })).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(sent).toEqual([{ action: 'policy', days: 30 }, { action: 'review', after: 0 }]);
    await user.click(screen.getByRole('button', { name: 'Remove selected' }));
    await user.click(screen.getByRole('button', { name: 'Remove local' }));
    expect(await screen.findByText('Check removal · #31')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Remove local' })).not.toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Recheck' }));
    expect(await screen.findByText('File kept')).toBeInTheDocument();
    expect(sent.slice(2)).toEqual([{ action: 'remove', review: 'once', issued: [31] }, { action: 'recheck', ticket: 'attempt' }]);
  });

  it('sets the gain for plans, and asks before it unpairs', async () => {
    const user = userEvent.setup();
    const fetch = stubFetch(role('configure'));
    open('/plan', []);
    send({ type: 'director', director: director() });
    await user.click(await screen.findByText('Settings'));
    const gain = screen.getByLabelText('Gain');
    await user.clear(gain);
    await user.type(gain, '-1');
    expect(screen.getByRole('button', { name: 'Save' })).toBeDisabled();
    await user.clear(gain);
    await user.type(gain, '120');
    await user.click(screen.getByRole('button', { name: 'Save' }));
    const [url, sent] = fetch.mock.calls[fetch.mock.calls.length - 1];
    expect([url, sent!.method]).toEqual(['api/v1/director/settings', 'PUT']);
    expect(JSON.parse(sent!.body as string)).toEqual({ ...planSettings, gain: 120 });

    await user.click(screen.getByRole('button', { name: 'Unpair' }));
    expect(fetch).not.toHaveBeenCalledWith('api/v1/director/unpair', { method: 'POST' });
    await user.click(screen.getByRole('button', { name: 'Confirm unpair' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/director/unpair', { method: 'POST' });
  });

  it('shows every requested camera mode and warns about a later filter at a different PA', async () => {
    stubFetch(role('operate'));
    open('/plan', []);
    const state = director();
    state.plan!.goals = [
      { ...goal('a', 'M 31', 'L'), bin: 2, readout_mode: 1, gain: 135, offset: 8, angle_degrees: 45 },
      { ...goal('c', 'M 31', 'Ha'), bin: 1, readout_mode: 0, gain: 0, offset: 0, angle_degrees: 0,
        problem: 'Connect a rotator for 0.0°' },
    ];
    send({ type: 'director', director: state });
    send({ type: 'safety', safety: safety({ is: 'safe' }, [weather()]) });
    expect(await screen.findByText('2×2 · Mode 1 · Gain 135 · Offset 8')).toBeInTheDocument();
    expect(screen.getByText('1×1 · Mode 0 · Gain 0 · Offset 0')).toBeInTheDocument();
    expect(screen.getAllByRole('heading', { name: 'M 31' })).toHaveLength(2);
    expect(screen.getByText('M 31 · Ha · Connect a rotator for 0.0°')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Start plan' })).toBeDisabled();
  });

  it('starts the plan, shows what it does, and stops it', async () => {
    const user = userEvent.setup();
    const fetch = stubFetch(role('operate'));
    open('/plan', []);
    send({ type: 'director', director: director() });
    send({ type: 'safety', safety: safety({ is: 'unwatched' }) });
    const start = await screen.findByRole('button', { name: 'Start plan' });
    const started = () => fetch.mock.calls.filter(([url]) => url === 'api/v1/director/start').map(([, sent]) => sent!.body);
    // nothing watches, so someone has to
    expect(start).toBeDisabled();
    await user.click(screen.getByLabelText('I’ll monitor the rig tonight'));
    await user.click(start);
    expect(started()).toEqual(['{"attended":true}']);
    expect(start).toBeDisabled();
    send({ type: 'safety', safety: safety({ is: 'safe' }, [weather()]) });
    expect(screen.getByText(/Pauses if unsafe/)).toBeInTheDocument();
    await user.click(start);
    expect(started()[1]).toBe('{"attended":false}');

    const frame = { goal_id: 'a', target: 'M 31', filter: 'Ha', seconds: 300,
      angle_degrees: 75, settings: { bin: 4, readout_mode: 1, gain: 80, offset: 6 } };
    const run = (stage: PlanStage) => ({ started_at_ms: 1_700_000_000_000, stage, taken: 3, frame });
    const uploads = { waiting: 2, sent: 1, refused: 0, problem: 'Uploads are off there' };
    send({ type: 'director', director: director({ run: run({ stage: 'working', step: 'exposing' }), uploads }) });
    const part = screen.getByRole('region', { name: 'Plan status' });
    expect(within(part).getByRole('status')).toHaveTextContent('Exposing');
    expect(within(part).getByText('M 31, Ha, 5 min')).toBeInTheDocument();
    expect(within(part).getByText('4×4 · Mode 1 · Gain 80 · Offset 6 · PA 75.0°')).toBeInTheDocument();
    expect(within(part).getByText(/1 sent, 2 waiting. Uploads are off there/)).toBeInTheDocument();
    await user.click(within(part).getByRole('button', { name: 'Stop plan' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/director/stop', { method: 'POST' });

    const reason = 'The night is over';
    send({ type: 'director', director: director({ run: run({ stage: 'done', reason }) }) });
    expect(within(part).getByRole('status')).toHaveTextContent(reason);
    expect(within(part).getByRole('button', { name: 'Start plan' })).toBeEnabled();
  });

  it('warns that a plan without a flip tracks past the meridian', async () => {
    stubFetch(role('operate'));
    const timed = { ...mount, state: { ...mount.state, sidereal_zero_ms: 1_700_000_000_000 } } as DeviceSummary;
    open('/plan', [timed]);
    send({ type: 'director', director: director() });
    expect(await screen.findByText(/tracks past the meridian.*Enable in Settings/)).toBeInTheDocument();
    const flip = { at_minutes: 5, track_until_minutes: null };
    send({ type: 'director', director: director({ settings: { ...planSettings, flip } }) });
    expect(screen.queryByText(/tracks past the meridian/)).toBeNull();
  });

  it('says why there is no plan, and lets a viewer only look', async () => {
    stubFetch(role('view'));
    open('/plan', []);
    const report = { standing: 'waiting', reason: 'The rig has no camera' } as const;
    const link = { ...director().link!, problem: 'PSF Guard cannot be reached', report };
    send({ type: 'director', director: director({ link, plan: null, no_plan: 'No project is active' }) });
    expect(screen.getByText('No project is active')).toBeInTheDocument();
    expect(screen.getByRole('alert')).toHaveTextContent('PSF Guard cannot be reached');
    expect(screen.getByText('Report pending. The rig has no camera')).toBeInTheDocument();
    await waitFor(() => expect(screen.queryByRole('button', { name: 'Unpair' })).toBeNull());
    expect(screen.queryByRole('button', { name: 'Refresh plan' })).toBeNull();
    send({ type: 'director', director: director({ link: null, plan: null }) });
    expect(screen.getByText('Pairing requires configure access.')).toBeInTheDocument();
  });

  it('says on every page that it is not safe', async () => {
    const user = userEvent.setup();
    const fetch = stubFetch(role('operate'));
    open('/focus', []);
    expect(screen.queryByRole('status', { name: 'Safety' })).toBeNull();
    const why = 'It says it is not safe';
    const rain = weather({ phase: 'unsafe', permits: false, reason: why });
    send({ type: 'safety', safety: safety({ is: 'unsafe', reason: `Weather: ${why}` }, [rain]) });
    const banner = screen.getByRole('status', { name: 'Safety' });
    expect(banner).toHaveTextContent(`Unsafe. Weather: ${why}.`);
    await user.click(within(banner).getByRole('link', { name: 'Review' }));
    const now = await screen.findByRole('region', { name: 'Safety now' });
    expect(within(now).getByText(why)).toBeInTheDocument();
    expect(screen.queryByText('Settings')).toBeNull();

    await user.click(within(now).getByText('Override'));
    const sure = within(now).getByRole('button', { name: 'Override source' });
    expect(sure).toBeDisabled();
    const minutes = within(now).getByLabelText('Minutes');
    await user.type(minutes, '721');
    expect(sure).toBeDisabled();
    await user.clear(minutes);
    await user.type(minutes, '30');
    await user.click(sure);
    const [url, sent] = fetch.mock.calls[fetch.mock.calls.length - 1];
    expect([url, sent!.body]).toEqual(['api/v1/safety/override', '{"source":"Weather","minutes":30}']);
    const until = Date.now() + 1_800_000;
    send({ type: 'safety', safety: safety({ is: 'safe' }, [{ ...rain, overridden_until_ms: until }]) });
    expect(within(now).getByText('Override active')).toHaveClass('notice-warning');
    expect(within(now).getByText(/Ignored until/)).toBeInTheDocument();
    await user.click(within(now).getByRole('button', { name: 'End override' }));
    expect(fetch.mock.lastCall![1]!.body).toBe('{"source":"Weather","minutes":0}');
    await user.click(screen.getByRole('link', { name: 'Focus' }));
    expect(screen.getByRole('status', { name: 'Safety' })).toHaveTextContent(/Weather override until/);
  });

  it('marks remote equipment separately from a direct network connection', () => {
    open('/devices', [
      { ...camera(null, 'remote'), backend: 'indi', network: 'bridge' },
      { ...camera(null, 'other'), backend: 'regain', network: 'direct' },
      focuser,
    ]);
    expect(screen.getByText(/Remote bridge/)).toHaveClass('attention');
    expect(screen.getByText(/other · Regain · Network/)).toBeInTheDocument();
    expect(screen.getByText('focuser · Regain')).toBeInTheDocument();
  });

  it('shows when safety depends on a remote bridge', () => {
    open('/safety', []);
    send({ type: 'safety', safety: safety({ is: 'safe' }, [weather({ network: 'bridge' })]) });
    expect(screen.getByText('Remote bridge')).toHaveClass('attention');
  });

  it('shows an active override and expiry to viewers without offering controls', async () => {
    stubDaemon({ accounts: true, name: 'vic', role: 'view' });
    open('/safety', []);
    const source = weather({ overridden_until_ms: Date.now() + 60_000 });
    send({ type: 'safety', safety: safety({ is: 'safe' }, [source]) });
    expect(await screen.findByText('View only')).toBeInTheDocument();
    expect(screen.getByText('Override active')).toHaveClass('notice-warning');
    expect(screen.getByText(/Ignored until/)).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'End override' })).toBeNull();
  });

  it('parks, closes the roof, and says how far it is', async () => {
    const user = userEvent.setup();
    const fetch = stubFetch(role('operate'));
    open('/safety', []);
    const open_ = { safe: true, roof: 'open' } as const;
    const roof = weather({ name: 'Roof', kind: 'roof', response: 'stop', reading: open_ });
    const rain = weather({ response: 'close' });
    send({ type: 'safety', safety: safety({ is: 'safe' }, [rain, roof]) });
    const part = within(await screen.findByRole('region', { name: 'Shutdown controls' }));
    expect(part.queryByText('Close roof')).toBeNull();
    const sources = [rain, { ...roof, closes: true }];
    const now = safety({ is: 'safe' }, sources);
    send({ type: 'safety', safety: now });
    await user.click(part.getByText('Close roof'));
    await user.click(part.getByRole('button', { name: 'Park & close' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/safety/close', { method: 'POST' });

    const reason = 'The roof is being closed';
    const closing = { ...now, verdict: { is: 'unsafe', reason } as const, acting: true, step: 'closing' as const };
    send({ type: 'safety', safety: closing });
    expect(screen.getByText('Closing roof.')).toBeInTheDocument();
    expect(part.getByRole('button', { name: 'Park & close' })).toBeDisabled();
    const trouble = 'Roof is not closed. It was told to close, and does not';
    send({ type: 'safety', safety: { ...closing, step: 'waiting', trouble } });
    expect(screen.getByRole('alert')).toHaveTextContent(`${trouble}. Retrying soon.`);
    await user.click(screen.getByRole('link', { name: 'Focus' }));
    expect(screen.getByRole('status', { name: 'Safety' })).toHaveTextContent(trouble);

    await user.click(screen.getByRole('link', { name: 'Safety' }));
    send({ type: 'safety', safety: now });
    const card = within(screen.getByRole('heading', { name: 'Weather' }).closest('article')!);
    await user.click(card.getByText('Drill'));
    expect(card.getByText(/parks the mount and closes the roof/)).toBeInTheDocument();
    await user.click(card.getByRole('button', { name: 'Run drill' }));
    const [url, sent] = fetch.mock.lastCall!;
    expect([url, sent!.body]).toEqual(['api/v1/safety/drill', '{"source":"Weather"}']);
  });

  it('keeps shutdown separate from Stop and blocks a second shutdown while busy', async () => {
    const user = userEvent.setup();
    const fetch = stubFetch(role('operate'));
    open('/safety', []);
    const now = safety({ is: 'unwatched' });
    send({ type: 'safety', safety: now });
    await user.click(await screen.findByText('Shut down'));
    const end = screen.getByRole('button', { name: 'End night' });
    expect(screen.getByText(/turns off cooling/)).not.toHaveTextContent('closes the roof');
    await user.click(end);
    expect(fetch).toHaveBeenLastCalledWith('api/v1/safety/shutdown', { method: 'POST' });
    send({ type: 'safety', safety: { ...now, acting: true, step: 'parking' } });
    expect(end).toBeDisabled();
    expect(screen.getByRole('button', { name: 'Stop' })).toBeEnabled();
  });

  it('sets weather and local limits with units and reports stale evidence', async () => {
    const user = userEvent.setup();
    const limit = { metric: 'sun_altitude', threshold: -12 } as const;
    const reading = { safe: true, roof: null, sample: { limit, value: -15.3, age_seconds: 2.1 } };
    const answers: Record<string, unknown> = {
      'api/v1/session': role('configure'),
      'api/v1/safety/settings': { sources: [], resume_minutes: 5 },
      'api/v1/safety/test': { reading, problem: null, milliseconds: 2 },
    };
    const fetch = vi.fn((url: string, init?: RequestInit) => {
      void init;
      return Promise.resolve({ json: () => Promise.resolve({ success: true, data: answers[url] ?? [], error: null }) });
    });
    vi.stubGlobal('fetch', fetch);
    open('/safety', []);
    send({ type: 'safety', safety: safety({ is: 'unwatched' }) });
    await user.click(await screen.findByRole('button', { name: 'Add limit' }));
    const save = screen.getByRole('button', { name: 'Save' });
    expect(save).toBeDisabled();
    await user.type(screen.getByLabelText('Alpaca URL'), 'station.lan:11111');
    await user.type(screen.getByLabelText('Max (m/s)'), '8');
    expect(save).toBeEnabled();
    await user.selectOptions(screen.getByLabelText('Reading'), 'sun_altitude');
    expect(screen.queryByLabelText('Alpaca URL')).toBeNull();
    expect(save).toBeDisabled();
    await user.type(screen.getByLabelText('Max (°)'), '-12');
    await user.click(screen.getByRole('button', { name: 'Test source' }));
    expect(await screen.findByText('Safe · -15.3 ° · 3 s old · 2 ms.')).toBeVisible();
    await user.click(save);
    const saved = fetch.mock.calls.find(([, init]) => init?.method === 'PUT')!;
    expect(JSON.parse(saved[1]!.body as string).sources[0]).toMatchObject({
      name: 'Sun altitude', kind: 'limit', address: '', limit, connect: false, device: 0, response: 'hold',
    });
    const state = weather({ kind: 'limit', name: 'Sun altitude', phase: 'stale', limit, reading,
      answered_at_ms: Date.now() - 35000, permits: false, reason: 'Reading expired' });
    send({ type: 'safety', safety: safety({ is: 'unsafe', reason: 'Stale Sun' }, [state]) });
    expect(screen.getByText('-15.3 °')).toBeVisible();
    expect(screen.getByText('-12 °')).toBeVisible();
    expect(screen.getByText('Age')).toBeVisible();
    expect(screen.getByText('Reading expired')).toBeVisible();
  });

  it('sets up a roof, after trying it out', async () => {
    const user = userEvent.setup();
    const roof = { is: 'unwatched' } as const;
    const answers: Record<string, unknown> = {
      'api/v1/session': role('configure'),
      'api/v1/safety/settings': { sources: [], resume_minutes: 5 },
      'api/v1/safety/test': { reading: { safe: false, roof: 'closed' }, problem: null, milliseconds: 12 },
    };
    const fetch = vi.fn((url: string, init?: RequestInit) => {
      void init;
      const data = answers[url] ?? [];
      return Promise.resolve({ json: () => Promise.resolve({ success: true, data, error: null }) });
    });
    vi.stubGlobal('fetch', fetch);
    open('/safety', []);
    send({ type: 'safety', safety: safety(roof) });
    await user.click(await screen.findByRole('button', { name: 'Add roof' }));
    expect(screen.getByRole('button', { name: 'Save' })).toBeDisabled();
    await user.type(screen.getByLabelText('Alpaca URL'), 'dome.lan:11111');
    await user.click(screen.getByRole('button', { name: 'Test source' }));
    expect(await screen.findByText('Roof closed · 12 ms.')).toBeInTheDocument();
    // it has nothing left to close itself
    expect(screen.queryByRole('option', { name: 'Stop, park & close roof' })).toBeNull();
    await user.click(screen.getByLabelText('Allow roof closure'));
    await user.click(screen.getByLabelText('Default timing'));
    const every = screen.getByLabelText('Poll interval (s)');
    expect(every).toHaveValue(5);
    await user.clear(every);
    await user.type(every, '10');
    await user.click(screen.getByLabelText('Warm on shutdown'));
    expect(screen.getByLabelText('Duration (s)')).toHaveValue(600);
    await user.click(screen.getByRole('button', { name: 'Save' }));
    const saved = fetch.mock.calls.find(([, init]) => init?.method === 'PUT')!;
    expect(saved[0]).toBe('api/v1/safety/settings');
    const { sources, resume_minutes, warm_up } = JSON.parse(saved[1]!.body as string);
    expect(warm_up).toEqual({ to_c: 5, seconds: 600 });
    expect(resume_minutes).toBe(5);
    expect(sources).toHaveLength(1);
    expect(sources[0]).toMatchObject({
      name: 'Roof',
      kind: 'roof',
      address: 'dome.lan:11111',
      device: 0,
      response: 'stop',
      closes: true,
      simulated: false,
      timing: { poll_seconds: 10, max_age_seconds: 30 },
    });
  });

  it('keeps Stop and the other pages when one page crashes', async () => {
    // React reports each crash on the console
    vi.spyOn(console, 'error').mockImplementation(() => {});
    const fetch = stubFetch([]);
    open('/image', [camera(frame(1), 'guide', analysis(1, { stars: undefined }))]);
    await userEvent.click(screen.getByRole('button', { name: 'Stars' }));
    expect(screen.getByRole('alert')).toHaveTextContent('This page crashed');
    await userEvent.click(screen.getByRole('button', { name: 'Stop' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/stop', { method: 'POST' });

    // the next state may be one the page can show
    send({ type: 'device', device: camera(frame(2)) });
    await userEvent.click(screen.getByRole('button', { name: 'Retry' }));
    expect(screen.getByText('#2, 2 s')).toBeInTheDocument();

    send({ type: 'device', device: camera(frame(3), 'guide', analysis(3, { stars: undefined })) });
    await userEvent.click(screen.getByRole('button', { name: 'Stars' }));
    expect(screen.getByRole('alert')).toHaveTextContent('This page crashed');
    await userEvent.click(screen.getByRole('link', { name: 'Journal' }));
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('keeps Stop when the whole console crashes', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => {});
    const fetch = stubFetch(['mount']);
    const store = new RigStore();
    const broken = Object.defineProperty({ ...store.getState() }, 'link', {
      get: () => {
        throw new Error('no link');
      },
    });
    store.getState = () => broken;
    render(
      <RigContext value={store}>
        <MemoryRouter>
          <App />
        </MemoryRouter>
      </RigContext>,
    );
    expect(screen.getByRole('alert')).toHaveTextContent('no link');
    await userEvent.click(screen.getByRole('button', { name: 'Stop' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/stop', { method: 'POST' });
    expect(screen.getByText('Stopped: mount')).toBeInTheDocument();
  });

  it('clears the remote session on revocation without offering local accounts', async () => {
    const fetch = stubDaemon({ accounts: true, name: 'ada', role: 'operate', live: true });
    open('/devices', [camera(null)]);
    expect(await screen.findByText('PSF Guard · ada · Operate')).toBeInTheDocument();
    expect(screen.queryByText('Pair phone')).toBeNull();
    expect(screen.queryByText('Sign-ins')).toBeNull();
    fetch.mockResolvedValue({ json: async () => ({ success: false, code: 'forbidden', error: 'Access revoked' }) });
    act(() => FakeEventSource.last.fail(FakeEventSource.CLOSED));
    expect(await screen.findByText('Access revoked')).toBeInTheDocument();
    expect(screen.queryByLabelText('Password')).toBeNull();
    expect(screen.queryByRole('button', { name: 'Stop' })).toBeNull();
    expect(screen.queryByText('Devices')).toBeNull();
    expect(FakeEventSource.last.readyState).toBe(FakeEventSource.CLOSED);
  });

  it('asks for a name and password, then shows the rig, and signs out', async () => {
    const ada: Session = { accounts: true, name: 'ada', role: 'operate' };
    const refused = { success: false, data: null, error: 'The name or the password is wrong', code: 'wrong_password' };
    const answer = { ...refused } as { success: boolean; [key: string]: unknown };
    const fetch = stubDaemon(SIGNED_OUT, answer);
    open('/devices', []);
    await userEvent.type(await screen.findByLabelText('Name'), 'ada');
    await userEvent.type(screen.getByLabelText('Password'), 'a dark clear night');
    // nothing here reaches the rig before the sign-in
    expect(screen.queryByRole('button', { name: 'Stop' })).toBeNull();
    expect(FakeEventSource.last.readyState).toBe(FakeEventSource.CLOSED);
    await userEvent.click(screen.getByRole('button', { name: 'Sign in' }));
    expect(screen.getByRole('alert')).toHaveTextContent('wrong');

    Object.assign(answer, { success: true, data: ada });
    await userEvent.click(screen.getByRole('button', { name: 'Sign in' }));
    expect(fetch).toHaveBeenLastCalledWith(
      'api/v1/session',
      expect.objectContaining({ body: '{"name":"ada","password":"a dark clear night"}' }),
    );
    act(() => FakeEventSource.last.open());
    send({ type: 'snapshot', devices: [focuser] });
    expect(screen.getByRole('article', { name: 'EAF' })).toBeInTheDocument();
    expect(screen.getByText('Signed in as ada')).toBeInTheDocument();

    await userEvent.click(screen.getByRole('button', { name: 'Sign out' }));
    expect(screen.getByLabelText('Password')).toHaveValue('');
    expect(FakeEventSource.last.readyState).toBe(FakeEventSource.CLOSED);
  });

  it('ends one other sign-in and keeps the current console live', async () => {
    const fetch = stubDaemon({ accounts: true, name: 'ada', role: 'view' });
    open('/devices', [focuser]);
    const button = await screen.findByRole('button', {name:'Sign-ins'});
    const mine = { id: 'a', client: 'Firefox · Linux', current: true, started_at_ms: 1000 };
    const phone = { ...mine, id:'b', current:false, client:'Safari · iPhone' };
    const answer = (data: unknown) =>
      fetch.mockResolvedValue({ json: () => Promise.resolve({ success: true, data, error: null } as never) });
    answer([phone,mine]);
    await userEvent.click(button);
    const panel = within(await screen.findByRole('region',{name:'Sign-ins'}));
    expect(panel.getByText('This device')).toBeVisible();
    expect(panel.queryByRole('button',{name:/Firefox/})).toBeNull();
    await userEvent.click(panel.getByRole('button',{name:/Sign out Safari/}));
    await userEvent.click(panel.getByRole('button',{name:'Cancel'}));
    await userEvent.click(panel.getByRole('button',{name:/Sign out Safari/}));
    answer([mine]);
    await userEvent.click(panel.getByRole('button',{name:'Confirm'}));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/session/devices/b',{method:'DELETE'});
    expect(panel.queryByText(/Safari/)).toBeNull();
    expect(panel.getByText(/Firefox/)).toBeVisible();
    expect(FakeEventSource.last.readyState).toBe(FakeEventSource.OPEN);
  });

  it('shows a code that a camera reads as the link to this rig', async () => {
    const fetch = stubDaemon({ accounts: true, name: 'ada', role: 'operate' });
    const code = '0123456789abcdef'.repeat(2);
    open('/devices', [focuser]);
    const add = await screen.findByRole('button', { name: 'Pair phone' });
    const answer = (data: unknown) =>
      fetch.mockResolvedValue({ json: () => Promise.resolve({ success: true, data, error: null } as never) });
    answer({ code, seconds: 300, address: 'http://192.168.1.20:7340/' });
    await userEvent.click(add);
    expect(fetch).toHaveBeenLastCalledWith('api/v1/session/pairing', { method: 'POST' });
    const picture = await screen.findByRole('img', { name: 'Pairing code' });
    expect(scan(picture)).toBe(`http://192.168.1.20:7340/#/pair/${code}`);

    await userEvent.click(screen.getByRole('button', { name: 'Close' }));
    answer({ code, seconds: 300, address: null });
    await userEvent.click(add);
    expect(await screen.findByText('--listen 0.0.0.0:7340')).toBeInTheDocument();
    expect(screen.queryByRole('img', { name: 'Pairing code' })).toBeNull();
  });

  it('signs a phone in with the code it scanned, sent once', async () => {
    const ada: Session = { accounts: true, name: 'ada', role: 'operate' };
    const fetch = stubDaemon(SIGNED_OUT, { success: true, data: ada, error: null });
    open('/pair/c0de', []);
    expect(await screen.findByText('Signed in as ada')).toBeInTheDocument();
    const sent = fetch.mock.calls.filter(([, init]) => init?.method === 'POST');
    expect(sent).toEqual([['api/v1/session', expect.objectContaining({ body: '{"code":"c0de"}' })]]);
  });

  it('says why a code did not work, and offers the way on', async () => {
    const spent = { success: false, data: null, error: 'This code was used already, or has run out' };
    stubDaemon(SIGNED_OUT, { ...spent, code: 'wrong_code' });
    open('/pair/c0de', []);
    expect(await screen.findByRole('alert')).toHaveTextContent('used already');
    await userEvent.click(screen.getByRole('link', { name: 'sign in' }));
    expect(screen.getByLabelText('Password')).toBeInTheDocument();
  });

  it.each(['/devices', '/image'])('offers no command to an account that may only watch, on %s', async (path) => {
    stubDaemon({ accounts: true, name: 'vic', role: 'view' });
    open(path, [camera(null), focuser]);
    await waitFor(() => expect(screen.queryByRole('button', { name: 'Stop' })).toBeNull());
    for (const name of ['Expose', 'Move', '+100']) {
      expect(screen.queryByRole('button', { name })).toBeNull();
    }
  });

  it('filters live events by file, alert and multiple search terms', async () => {
    stubFetch([]);
    open('/journal', [camera(null, 'main')]);
    expect(screen.getByText('No events')).toBeInTheDocument();
    const add = (seq: number, record: object) =>
      send({ type: 'journal', entry: { seq, at_ms: 1_700_000_000_000 + seq, device: 'main', record } });
    add(1, { kind: 'command_finished', issued: 17, outcome: { result: 'done' } });
    add(2, { kind: 'frame_saved', file: 'night/Ha_1.fits', issued: 18, bytes: 1024, sha256: '' });
    add(3, { kind: 'connection_changed', connection: { state: 'lost', reason: 'Cable unplugged' } });
    const events = () => screen.getAllByRole('listitem');
    expect(events()).toHaveLength(3);
    expect(events()[0]).toHaveTextContent('Cable unplugged');
    await userEvent.click(screen.getByRole('button', { name: 'Files' }));
    expect(events()).toHaveLength(1);
    expect(events()[0]).toHaveTextContent('night/Ha_1.fits');
    expect(within(events()[0]).getByRole('link')).toHaveAttribute('href', '/run/main?capture=18');
    const search = screen.getByRole('searchbox', { name: 'Search events' });
    await userEvent.type(search, 'MAIN ha_2');
    expect(screen.getByText('No matches')).toBeInTheDocument();
    add(4, { kind: 'frame_saved', file: 'night/Ha_2.fits', issued: 19, bytes: 1024, sha256: '' });
    expect(events()[0]).toHaveTextContent('night/Ha_2.fits');
    await userEvent.clear(search);
    await userEvent.click(screen.getByRole('button', { name: 'Alerts' }));
    expect(events()).toHaveLength(1);
    expect(events()[0]).toHaveTextContent('Cable unplugged');
    await userEvent.click(screen.getByRole('button', { name: 'All' }));
    expect(screen.getByText('4 of 4')).toBeInTheDocument();
  });

  it('opens on the run and groups equipment pages under Setup', async () => {
    stubFetch([]);
    open('/', [camera(null)]);
    await screen.findByRole('form', { name: 'New run' });
    const nav = within(screen.getByRole('navigation', { name: 'Pages' }));
    expect(nav.getAllByRole('link').map((link) => link.textContent)).toEqual(['Run', 'Journal', 'Setup']);
    expect(nav.getByRole('link', { name: 'Run' })).toHaveAttribute('aria-current', 'page');
    await userEvent.click(nav.getByRole('link', { name: 'Setup' }));
    const setup = within(screen.getByRole('navigation', { name: 'Setup' }));
    expect(setup.getByRole('link', { name: 'Devices' })).toHaveAttribute('aria-current', 'page');
    await userEvent.click(setup.getByRole('link', { name: 'Focus' }));
    expect(screen.getByRole('link', { name: 'Focus' })).toHaveAttribute('aria-current', 'page');
    expect(nav.getByRole('link', { name: 'Setup' })).toHaveAttribute('aria-current', 'page');
    await userEvent.click(nav.getByRole('link', { name: 'Run' }));
    expect(screen.queryByRole('navigation', { name: 'Setup' })).toBeNull();
  });

  it.each(['/devices', '/image', '/journal'])('has Stop on %s', async (path) => {
    const fetch = stubFetch([]);
    open(path, [camera(null)]);
    fetch.mockResolvedValue({
      json: () => Promise.resolve({ success: true, data: ['mount', 'focuser'], error: null } as never),
    });
    await userEvent.click(screen.getByRole('button', { name: 'Stop' }));
    expect(fetch).toHaveBeenLastCalledWith('api/v1/stop', { method: 'POST' });
    expect(screen.getByText('Stopped: mount, focuser')).toBeInTheDocument();
  });

  it('warns that values may be old while the stream is down', () => {
    stubFetch([]);
    open('/devices', [focuser]);
    expect(screen.queryByRole('alert')).toBeNull();
    act(() => FakeEventSource.last.fail(FakeEventSource.CONNECTING));
    expect(screen.getByRole('alert')).toHaveTextContent('may be outdated');
  });

  it('keeps the last frame and its stars up until the next has arrived', () => {
    stubFetch([]);
    open('/image', [camera(frame(1))]);
    expect(probe()).toHaveAttribute('src', 'api/v1/devices/guide/frames/a1-1');
    expect(picture()).toBeNull();
    load(probe(), 640, 480);
    load(picture()!, 640, 480);
    expect(screen.queryByTestId('frame-stars')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Stars' }));
    expect(screen.getByTestId('frame-stars').querySelectorAll('circle')).toHaveLength(1);

    // measured before its picture came
    send({ type: 'device', device: camera(frame(2), 'guide', analysis(2, { stars: [] })) });
    expect(probe()).toHaveAttribute('src', 'api/v1/devices/guide/frames/a1-2');
    expect(picture()).toHaveAttribute('src', 'api/v1/devices/guide/frames/a1-1');
    expect(screen.getByTestId('frame-stars').querySelectorAll('circle')).toHaveLength(1);

    load(probe(), 640, 480);
    load(picture()!, 640, 480);
    expect(picture()).toHaveAttribute('src', 'api/v1/devices/guide/frames/a1-2');
    expect(screen.getByTestId('frame-stars').querySelectorAll('circle')).toHaveLength(0);
  });

  it('shows a frame before it has been measured', () => {
    stubFetch([]);
    open('/image', [camera(frame(1), 'guide', null)]);
    load(probe(), 640, 480);
    load(picture()!, 640, 480);
    const fact = (name: string) => screen.queryByText(name, { selector: 'dt' })?.nextSibling?.textContent;
    expect(fact('Measured')).toBe('Measuring');
    expect(fact('Stars')).toBeUndefined();
    expect(screen.queryByTestId('frame-stars')).toBeNull();

    send({ type: 'device', device: camera(frame(1)) });
    expect(fact('Measured')).toBeUndefined();
    expect(fact('Stars')).toBe('1');
    expect(fact('HFR')).toBe('1.75 ± 0.00 px');
    expect(fact('Background')).toBe('602 ADU, noise 8.1');
    fireEvent.click(screen.getByRole('button', { name: 'Stars' }));
    expect(screen.getByTestId('frame-stars').querySelectorAll('circle')).toHaveLength(1);

    // the next frame does not take the last one's stars
    send({ type: 'device', device: camera(frame(2), 'guide', analysis(1)) });
    load(probe(), 640, 480);
    load(picture()!, 640, 480);
    expect(fact('Measured')).toBe('Measuring, showing #1');
    expect(screen.queryByTestId('frame-stars')).toBeNull();

    // only the brightest of many are named one by one
    const many = { star_count: 2819, saturated_count: 112, hfr: null };
    send({ type: 'device', device: camera(frame(2), 'guide', analysis(2, many)) });
    expect(fact('Stars')).toBe('2819, 112 saturated, brightest 1 marked');
    expect(fact('HFR')).toBeUndefined();

    const failed = { result: 'failed', sequence: 2, reason: 'The worker ended' } as const;
    send({ type: 'device', device: camera(frame(2), 'guide', failed) });
    expect(fact('Measured')).toBe('Failed. The worker ended');
    expect(fact('Stars')).toBeUndefined();
  });

  it('says where a light points, once that frame is solved', () => {
    stubFetch([]);
    const fact = (name: string) => screen.queryByText(name, { selector: 'dt' })?.nextSibling?.textContent;
    open('/image', [camera(frame(2), 'guide', analysis(2), solve(1))]);
    expect(fact('Solved')).toBe('Solving');
    expect(fact('Centre')).toBeUndefined();

    send({ type: 'device', device: camera(frame(2), 'guide', analysis(2), solve(2)) });
    expect(fact('Solved')).toBeUndefined();
    expect(fact('Centre')).toBe('5h 35m 17s, −5° 23′ 28″ (J2000)');
    expect(fact('Field')).toBe('16.0′ × 12.0′, 1.50″/px');
    expect(fact('Rotation')).toBe('180.5°');
    expect(fact('Mount offset')).toBe('3.1′');

    const other = solve(2, { mirrored: true, mount_offset_arcsec: null });
    send({ type: 'device', device: camera(frame(2), 'guide', analysis(2), other) });
    expect(fact('Rotation')).toBe('180.5°, mirrored');
    expect(fact('Mount offset')).toBeUndefined();

    const failed = { result: 'failed', sequence: 2, reason: 'Too few stars' } as const;
    send({ type: 'device', device: camera(frame(2), 'guide', analysis(2), failed) });
    expect(fact('Solved')).toBe('Failed. Too few stars');

    send({ type: 'device', device: camera(frame(3, { image_type: 'dark' }), 'guide', analysis(3), solve(2)) });
    expect(fact('Solved')).toBeUndefined();
    expect(fact('Centre')).toBeUndefined();
  });

  it('maps measured regions to the binned image and drops earlier maps', async () => {
    stubFetch([]);
    const field = {
      cells: Array.from({ length: 9 }, (_, index) => ({ stars: 18, hfr: index === 8 ? 3.25 : 2 })),
      minimum_stars: 3, spread_percent: 62.5, curvature_percent: 15.625,
    };
    const full = (seq: number) => frame(seq, { width: 6400, height: 4800, bayer: 'RGGB' });
    open('/image', [camera(full(1), 'guide', analysis(1, { field }))]);
    const box = document.querySelector('.zoom-container')!;
    vi.spyOn(box, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 375, 320));
    load(probe(), 1600, 1200);
    load(picture()!, 1600, 1200);
    const control = screen.getByRole('button', { name: 'Field' });
    fireEvent.click(control);
    const panel = screen.getByRole('group', { name: 'Field sharpness' });
    expect(panel).toHaveTextContent('Spread 62.5%');
    expect(panel).toHaveTextContent('Corners 15.6%');
    fireEvent.click(within(panel).getByRole('button', { name: /Bottom right · HFR 3.25 px · 18 stars/ }));
    expect(control).toHaveFocus();
    expect(control).toHaveAttribute('aria-expanded', 'false');
    await waitFor(() => expect(document.querySelector('.frame-tile[src*="color=true&x=5376&y=3840"]')).toBeTruthy());
    fireEvent.click(control);
    send({ type: 'device', device: camera(full(2), 'guide', analysis(2)) });
    expect(screen.getByRole('group', { name: 'Field sharpness' })).toBeInTheDocument();
    load(probe(), 1600, 1200);
    load(picture()!, 1600, 1200);
    expect(screen.queryByRole('group', { name: 'Field sharpness' })).toBeNull();
    expect(screen.queryByRole('button', { name: 'Field' })).toBeNull();
  });

  it('draws stars in the frame’s own pixels over a binned picture', () => {
    stubFetch([]);
    open('/image', [camera(frame(1, { width: 6400, height: 4800 }))]);
    load(probe(), 1600, 1200);
    load(picture()!, 1600, 1200);
    fireEvent.click(screen.getByRole('button', { name: 'Stars' }));
    const stars = screen.getByTestId('frame-stars');
    expect(stars).toHaveAttribute('viewBox', '0 0 6400 4800');
    expect(stars).toHaveAttribute('width', '1600');
    expect(stars.querySelector('circle')).toHaveAttribute('cx', '100.5');
  });

  it.each([[375, 512], [1440, 760]])('keeps native tiles and color on the correct exposure at %i × %i', async (width, height) => {
    stubFetch([]);
    const nextFrame = (sequence: number) => camera(frame(sequence, { width: 6400, height: 4800, bayer: 'RGGB' }));
    open('/image', [nextFrame(1)]);
    const box = document.querySelector('.zoom-container')!;
    vi.spyOn(box, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, width, height));
    expect(probe()).toHaveAttribute('src', 'api/v1/devices/guide/frames/a1-1?color=true');
    load(probe(), 1600, 1200);
    load(picture()!, 1600, 1200);
    const tile = () => document.querySelector<HTMLImageElement>('.frame-tile');
    expect(tile()).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: '100%' }));
    await waitFor(() => expect(tile()?.src).toContain('a1-1?color=true&x='));
    expect(tile()?.style.transform).toContain('scale(1, 1)');
    fireEvent.mouseDown(box, { clientX: 150, clientY: 150 });
    fireEvent.mouseMove(box, { clientX: -7000, clientY: -7000 });
    fireEvent.mouseUp(box);
    await waitFor(() => expect(document.querySelector('.frame-tile[src*="x=6144&y=4608&width=256&height=192"]')).toBeTruthy());
    const old = tile()!;
    send({ type: 'device', device: nextFrame(2) });
    fireEvent.load(old);
    expect(tile()).toBeNull();
    load(probe(), 1600, 1200);
    load(picture()!, 1600, 1200);
    await waitFor(() => expect(tile()?.src).toContain('a1-2?color=true&x='));
    fireEvent.click(screen.getByRole('button', { name: 'Color' }));
    expect(probe()).toHaveAttribute('src', 'api/v1/devices/guide/frames/a1-2');
    expect(tile()).toBeNull();
    load(probe(), 1600, 1200);
    load(picture()!, 1600, 1200);
    await waitFor(() => expect(tile()?.src).toContain('a1-2?x='));
    fireEvent.click(screen.getByRole('button', { name: 'Fit' }));
    expect(tile()).toBeNull();
  });

  it('hides the stars, and shows the camera the address names', async () => {
    stubFetch([]);
    open('/image/main', [camera(frame(1)), camera(frame(4), 'main')]);
    expect(screen.getByRole('combobox', { name: 'Camera' })).toHaveValue('main');
    expect(probe()).toHaveAttribute('src', 'api/v1/devices/main/frames/a1-4');
    load(probe(), 640, 480);
    load(picture()!, 640, 480);
    const toggle = screen.getByRole('button', { name: 'Stars' });
    expect(toggle).toHaveAttribute('aria-pressed', 'false');
    await userEvent.click(toggle);
    expect(screen.getByTestId('frame-stars')).toBeInTheDocument();
    await userEvent.click(toggle);
    expect(screen.queryByTestId('frame-stars')).toBeNull();

    await userEvent.selectOptions(screen.getByRole('combobox', { name: 'Camera' }), 'guide');
    expect(probe()).toHaveAttribute('src', 'api/v1/devices/guide/frames/a1-1');
  });
});
