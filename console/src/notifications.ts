import type { Notice } from './alerts';

export type Delivery = 'off' | 'asking' | 'on' | 'denied' | 'unavailable';

export function support(): Delivery {
  if (!window.isSecureContext || typeof Notification === 'undefined' ||
      typeof Notification.requestPermission !== 'function') return 'unavailable';
  return Notification.permission === 'denied' ? 'denied' : 'off';
}

const test: Notice = {
  title: 'Alerts on', subject: 'PSF Capture', action: 'View alerts',
  source: 'test', tone: 'clear', href: '/journal?view=alerts',
};

type Open = { token: string; href: string; native?: Notification; tag: string };

/** Only this console tab can handle its alerts. No subscription, remote
 * push, message persistence or commands. The relay never installs code
 * on Guard's origin. */
export class Notifications {
  private generation = 0;
  private visible = new Map<string, Open>();
  private worker?: Promise<ServiceWorkerRegistration>;
  private listening?: ServiceWorkerRegistration;
  private state: Delivery = support();

  private readonly live: boolean;
  private readonly changed: (state: Delivery) => void;
  constructor(live: boolean, changed: (state: Delivery) => void) {
    this.live = live;
    this.changed = changed;
  }

  private set(state: Delivery) {
    this.state = state;
    this.changed(state);
  }

  async enable() {
    const id = ++this.generation;
    if (support() !== 'off') return this.set(support());
    this.set('asking');
    try {
      const granted = Notification.permission === 'granted' ? 'granted' : await Notification.requestPermission();
      if (id !== this.generation) return;
      if (granted !== 'granted') return this.set(granted === 'denied' ? 'denied' : 'off');
      this.set('on');
      await this.notify(test);
    } catch {
      if (id === this.generation) this.disable('unavailable');
    }
  }

  private open(item: Open) {
    if (this.visible.get(item.tag) !== item || this.state !== 'on') return;
    this.close(item);
    window.focus();
    window.location.hash = item.href;
  }

  private clicked = (event: MessageEvent) => {
    if (event.origin !== window.location.origin || event.data?.type !== 'capture-alert' ||
        !this.listening?.active || event.source !== this.listening.active) return;
    for (const item of this.visible.values()) {
      if (item.token === event.data.token) this.open(item);
    }
  };

  private async register() {
    if (this.live || !navigator.serviceWorker) throw Error('No local worker');
    // A separate scope prevents the worker from controlling the console.
    const registration = await navigator.serviceWorker.register('./alerts-worker.js', { scope: './capture-alerts/' });
    const worker = registration.installing ?? registration.waiting;
    if (!registration.active && worker) {
      await new Promise<void>((resolve, reject) => {
        const finish = () => {
          clearTimeout(timeout);
          worker.removeEventListener('statechange', check);
          if (worker.state === 'activated') resolve();
          else reject(Error('Worker unavailable'));
        };
        const check = () => {
          if (worker.state === 'activated' || worker.state === 'redundant') finish();
        };
        const timeout = setTimeout(finish, 10_000);
        worker.addEventListener('statechange', check);
        check();
      });
    }
    if (!registration.active) throw Error('Worker inactive');
    return registration;
  }

  async notify(notice: Notice) {
    if (this.state !== 'on') return;
    if (Notification.permission !== 'granted') return this.disable(support());
    const id = this.generation;
    const tag = notice.source;
    const old = this.visible.get(tag);
    if (old) this.close(old);
    const item: Open = { tag, token: crypto.randomUUID(), href: notice.href };
    this.visible.set(tag, item);
    const body = [notice.subject.slice(0, 100), notice.action].filter(Boolean).join(' · ');
    const data = { token: item.token };
    const options = { body, tag: 'capture-' + item.token, data };
    const current = () => id === this.generation && this.visible.get(tag) === item;
    if (!this.worker) {
      try {
        const native = new Notification(notice.title, options);
        item.native = native;
        native.onclick = () => this.open(item);
        native.onclose = () => { if (current()) this.visible.delete(tag); };
        native.onerror = () => { if (current()) this.disable('unavailable'); };
        return;
      } catch {
        // Some mobile browsers require a service worker to display alerts.
        this.worker = this.register();
      }
    }
    try {
      const registration = await this.worker;
      if (!current()) return;
      this.listening = registration;
      navigator.serviceWorker.addEventListener('message', this.clicked);
      await registration.showNotification(notice.title, options);
      if (!current()) this.dismiss(registration, item);
    } catch {
      if (current()) this.disable('unavailable');
    }
  }

  private dismiss(registration: ServiceWorkerRegistration, item: Open) {
    void registration.getNotifications({ tag: 'capture-' + item.token })
      .then(all => all.forEach(n => n.close())).catch(() => {});
  }

  private close(item: Open) {
    this.visible.delete(item.tag);
    item.native?.close();
    if (this.listening && !item.native) this.dismiss(this.listening, item);
  }

  clear() {
    this.generation++;
    for (const item of this.visible.values()) this.close(item);
    if (this.state === 'asking') this.set('off');
  }

  disable(state: Delivery = support()) {
    this.clear();
    if (this.listening) navigator.serviceWorker.removeEventListener('message', this.clicked);
    this.listening = undefined;
    this.worker = undefined;
    this.set(state);
  }
}
