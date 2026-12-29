import { describe, expect, it, vi } from 'vitest';
import { Notifications, support } from './notifications';
import type { Notice } from './alerts';

const notice: Notice = {
  source: 'run-main', title: 'Run paused', tone: 'hold',
  subject: 'M81 · main · 3/8', action: 'Review hold', href: '/run/main',
  detail: 'Driver error, file path and other private details',
};

function mobile() {
  vi.stubGlobal('isSecureContext', true);
  vi.stubGlobal('Notification', class Mobile {
    static permission = 'granted';
    static requestPermission = vi.fn();
    constructor() { throw new TypeError('Use a service worker'); }
  });
  const close = vi.fn();
  const registration = {
    active: {}, showNotification: vi.fn(async (_title: string, options: NotificationOptions) => options),
    getNotifications: vi.fn(async () => [{ close }]),
  };
  const serviceWorker = Object.assign(new EventTarget(), { register: vi.fn(async () => registration) });
  vi.stubGlobal('navigator', { serviceWorker });
  return { serviceWorker, registration, close };
}

describe('browser alerts', () => {
  it('does not prompt over an insecure connection', () => {
    vi.stubGlobal('isSecureContext', false);
    expect(support()).toBe('unavailable');
  });

  it('ignores a late permission grant after the user leaves', async () => {
    vi.stubGlobal('isSecureContext', true);
    let grant!: (decision: string) => void;
    const permission = new Promise<string>(resolve => { grant = resolve; });
    vi.stubGlobal('Notification', { permission: 'default', requestPermission: () => permission });
    const changed = vi.fn();
    const alerts = new Notifications(false, changed);
    const pending = alerts.enable();
    alerts.disable();
    grant('granted');
    await pending;
    expect(changed).not.toHaveBeenCalledWith('on');
  });

  it('uses a scoped local worker on mobile and closes its own alerts on logout', async () => {
    const { serviceWorker, registration, close } = mobile();
    const changed = vi.fn();
    const alerts = new Notifications(false, changed);
    await alerts.enable();
    await alerts.notify(notice);
    expect(serviceWorker.register).toHaveBeenCalledWith('./alerts-worker.js', { scope: './capture-alerts/' });
    expect(changed).toHaveBeenLastCalledWith('on');
    const options = registration.showNotification.mock.calls[1][1];
    expect(options.body).toEqual('M81 · main · 3/8 · Review hold');
    expect(JSON.stringify(options)).not.toContain('Driver error');
    alerts.disable();
    await Promise.resolve();
    expect(registration.getNotifications).toHaveBeenCalledWith({ tag: options.tag });
    expect(close).toHaveBeenCalledTimes(2);
    await alerts.notify(notice);
    expect(registration.showNotification).toHaveBeenCalledTimes(2);
  });

  it('never installs workers on a Live relay', async () => {
    const { serviceWorker } = mobile();
    const changed = vi.fn();
    const alerts = new Notifications(true, changed);
    await alerts.enable();
    expect(serviceWorker.register).not.toHaveBeenCalled();
    expect(changed).toHaveBeenLastCalledWith('unavailable');
  });
});
