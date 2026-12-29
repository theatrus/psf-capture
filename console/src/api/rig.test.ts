import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { camera, entry, FakeEventSource, frame, stubEventSource, stubFetch } from '../test/fakes';
import { RigStore } from './rig';

const setVisibility = (value: DocumentVisibilityState) => {
  vi.spyOn(document, 'visibilityState', 'get').mockReturnValue(value);
  document.dispatchEvent(new Event('visibilitychange'));
};

describe('RigStore', () => {
  let store: RigStore;
  let stop: () => void;

  beforeEach(() => {
    vi.useFakeTimers();
    stubEventSource();
    stubFetch([entry(2), entry(1)]);
    store = new RigStore();
    stop = store.start();
    FakeEventSource.last.open();
  });
  afterEach(() => {
    stop();
    vi.restoreAllMocks();
    vi.useRealTimers();
  });

  const guide = () => store.getState().devices.find((d) => d.id === 'guide');

  it('keeps routine results separate across cancel, reconnect and review', () => {
    const stream = FakeEventSource.last;
    const steps = [{ op: 'snapshot' }];
    const named = { camera: 'main', name: 'Inspect', hooks: [], steps };
    const running = { ...named, id: 'old', stage: { stage: 'running' }, results: [], acknowledged_by: null };
    const state = { book: { revision: 1, routines: [named] }, duties: [], active: [running], recent: [], interrupted: [] };
    const emit = (version: number, run: object) => stream.send({ version, type: 'journal',
      entry: { ...entry(version), record: { kind: 'routine_progress', run } },
    });
    stream.send({ version: 6, type: 'snapshot', routines: state, devices: [camera(null)] });
    emit(7, { ...running, stage: { stage: 'cancelling' } });
    emit(8, { ...running, stage: { stage: 'cancelled' } });
    expect(store.getState().routines).toMatchObject({ active: [], recent: [{ id: 'old', stage: { stage: 'cancelled' } }] });
    const again = { ...running, id: 'new' };
    emit(9, again);
    const interrupted = { ...again, stage: { stage: 'interrupted', reason: 'Verify' } };
    stream.send({ version: 14, type: 'snapshot', devices: [], routines: {
      ...state, active: [], interrupted: [interrupted],
    } });
    emit(11, again);
    expect(store.getState().routines).toMatchObject({ active: [], interrupted: [{ id: 'new' }] });
    emit(15, { ...interrupted, acknowledged_by: { source: 'console' } });
    expect(store.getState().routines).toMatchObject({ active: [], interrupted: [], recent: [{ id: 'new' }] });
    stream.send({ version: 16, type: 'journal', entry: { ...entry(16),
      record: { kind: 'routines_changed', book: { revision: 2, routines: [] } },
    } });
    expect(store.getState().routines?.book).toEqual({ revision: 2, routines: [] });
  });

  it('starts from the snapshot, applies changes and names the run', () => {
    expect(store.getState().loaded).toBe(false);
    FakeEventSource.last.send({ version: 5, type: 'snapshot', devices: [camera(null)] }, 'beef');
    expect(store.getState()).toMatchObject({ link: 'live', loaded: true, run: 'beef' });
    FakeEventSource.last.send({ version: 6, type: 'device', device: camera(frame(1)) }, 'beef');
    expect(guide()?.state).toMatchObject({ last_frame: { sequence: 1 } });
    FakeEventSource.last.send({ version: 7, type: 'device', device: camera(null, 'main') }, 'beef');
    expect(store.getState().devices.map((d) => d.id)).toEqual(['guide', 'main']);
  });

  it('drops a change older than the snapshot', () => {
    FakeEventSource.last.send({ version: 9, type: 'snapshot', devices: [camera(frame(3))] });
    FakeEventSource.last.send({ version: 8, type: 'device', device: camera(frame(2)) });
    expect(guide()?.state).toMatchObject({ last_frame: { sequence: 3 } });
  });

  it('starts over when a restarted daemon counts from the bottom', () => {
    FakeEventSource.last.send({ version: 90, type: 'snapshot', devices: [camera(frame(3))] }, 'old');
    FakeEventSource.last.send({ version: 1, type: 'snapshot', devices: [camera(null)] }, 'new');
    FakeEventSource.last.send({ version: 2, type: 'device', device: camera(frame(1)) }, 'new');
    expect(store.getState().run).toBe('new');
    expect(guide()?.state).toMatchObject({ last_frame: { sequence: 1 } });
  });

  it('joins the journal and the stream, newest first and each entry once', async () => {
    FakeEventSource.last.send({ version: 1, type: 'snapshot', devices: [] });
    FakeEventSource.last.send({ version: 2, type: 'journal', entry: entry(3) });
    FakeEventSource.last.send({ version: 3, type: 'journal', entry: entry(2) });
    await vi.advanceTimersByTimeAsync(0);
    expect(store.getState().journal.map((e) => e.seq)).toEqual([3, 2, 1]);
  });

  it('replaces an apparently live stream when both messages and heartbeats stop', () => {
    const first = FakeEventSource.last;
    first.send({ version: 1, type: 'snapshot', devices: [camera(frame(2))] });
    vi.advanceTimersByTime(10_000);
    first.dispatchEvent(new Event('heartbeat'));
    vi.advanceTimersByTime(10_000);
    first.send({ version: 2, type: 'device', device: camera(frame(3)) });
    vi.advanceTimersByTime(10_000);
    expect(FakeEventSource.all).toHaveLength(1);
    expect(store.getState().link).toBe('live');
    vi.advanceTimersByTime(5_000);
    expect(first.readyState).toBe(FakeEventSource.CLOSED);
    expect(store.getState().link).toBe('reconnecting');
    const replacement = FakeEventSource.last;
    replacement.open();
    replacement.send({ version: 1, type: 'snapshot', devices: [camera(null)] }, 'new');
    expect(store.getState()).toMatchObject({ link: 'live', run: 'new' });
    expect(guide()?.state).toMatchObject({ last_frame: null });
    stop();
    vi.advanceTimersByTime(60_000);
    expect(FakeEventSource.all).toHaveLength(2);
  });

  it('leaves a broken stream to the browser, and reopens one it gave up on', () => {
    FakeEventSource.last.fail(FakeEventSource.CONNECTING);
    expect(store.getState().link).toBe('reconnecting');
    vi.advanceTimersByTime(10_000);
    expect(FakeEventSource.all).toHaveLength(1);

    FakeEventSource.last.fail(FakeEventSource.CLOSED);
    vi.advanceTimersByTime(10_000);
    expect(FakeEventSource.all).toHaveLength(2);
    FakeEventSource.last.open();
    expect(store.getState().link).toBe('live');
  });

  it('drops the preview and journal as soon as a remote sign-out closes the stream', async () => {
    stop();
    stubFetch({accounts:true, name:'ada', role:'operate'});
    store = new RigStore();
    stop = store.start();
    await vi.advanceTimersByTimeAsync(0);
    const browser = FakeEventSource.last;
    browser.open();
    stubFetch([entry(1)]);
    browser.send({version:2, type:'snapshot',devices:[camera(frame(2))]});
    await vi.advanceTimersByTimeAsync(0);
    expect(store.getState().journal).toHaveLength(1);
    stubFetch({accounts:true, name:null, role:null});
    browser.fail(FakeEventSource.CONNECTING);
    await vi.advanceTimersByTimeAsync(0);
    browser.send({version:3, type:'journal',entry:entry(3)});
    expect(browser.readyState).toBe(FakeEventSource.CLOSED);
    expect(store.getState().journal).toEqual([]);
    expect(store.getState().devices).toEqual([]);
    expect(store.getState().session?.role).toBeNull();
  });

  it('stops trying once the daemon says the session has ended', async () => {
    stubFetch({ accounts: true, name: null, role: null });
    FakeEventSource.last.fail(FakeEventSource.CLOSED);
    await vi.advanceTimersByTimeAsync(10_000);
    expect(store.getState().session?.role).toBeNull();
    const tries = FakeEventSource.all.length;
    await vi.advanceTimersByTimeAsync(60_000);
    expect(FakeEventSource.all).toHaveLength(tries);
  });

  it('opens a new stream when a phone wakes, but not after a glance away', () => {
    const first = FakeEventSource.last;
    setVisibility('hidden');
    vi.advanceTimersByTime(2000);
    setVisibility('visible');
    expect(FakeEventSource.all).toHaveLength(1);

    setVisibility('hidden');
    vi.advanceTimersByTime(60_000);
    setVisibility('visible');
    expect(FakeEventSource.all).toHaveLength(2);
    expect(first.readyState).toBe(FakeEventSource.CLOSED);
  });
});
