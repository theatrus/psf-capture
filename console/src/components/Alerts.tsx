import { useCallback, useEffect, useLayoutEffect, useMemo, useState, type ReactNode } from 'react';
import { Bell, BellRing } from 'lucide-react';
import { Link } from 'react-router-dom';
import { alertFor } from '../alerts';
import { AlertContext, useAlerts, type Alerts } from '../hooks/useAlerts';
import { useRig, useRigStore } from '../hooks/useRig';
import { Notifications, support } from '../notifications';

export function AlertProvider({ children, live, identity }: { children: ReactNode; live: boolean; identity: string }) {
  const store = useRigStore();
  const [delivery, setDelivery] = useState(support);
  const channel = useMemo(() => new Notifications(live, setDelivery), [live]);
  const [list, update] = useState<Alerts['list']>([]);
  const [unread, count] = useState(0);
  const read = useCallback(() => count(0), []);

  useLayoutEffect(() => {
    update([]);
    count(0);
    const off = store.onFresh((before, event, after) => {
      const notice = alertFor(before, event, after);
      if (!notice) return;
      const item = { ...notice, at: Date.now(), id: event.version };
      update(items => [item, ...items].slice(0, 30));
      count(n => Math.min(30, n + 1));
      void channel.notify(notice);
    });
    let linked = store.getState().link;
    const disconnect = store.subscribe(() => {
      const { link, session } = store.getState();
      if (!session?.role) channel.disable();
      else if (linked !== link && link !== 'live') channel.clear();
      linked = link;
    });
    const close = () => channel.clear();
    window.addEventListener('pagehide', close);
    return () => {
      off();
      disconnect();
      window.removeEventListener('pagehide', close);
      channel.disable();
    };
  }, [store, channel, identity]);

  const toggle = () => delivery === 'on' ? channel.disable() : void channel.enable();
  const clear = () => { update([]); read(); channel.clear(); };
  return <AlertContext.Provider value={{ list, delivery, unread, toggle, clear, read }}>{children}</AlertContext.Provider>;
}

export function AlertLink() {
  const { unread, list } = useAlerts();
  const latest = unread ? list[0] : undefined;
  return (
    <Link className="alert-link" to="/journal?view=alerts" aria-label="Notifications"
      title={latest ? latest.title + ' · ' + latest.action : 'Notifications'}>
      {latest ? <BellRing size={19} /> : <Bell size={19} />}
      {latest && <span className={'alert-count ' + latest.tone}>{unread > 9 ? '9+' : unread}</span>}
      <span className="alert-announce" aria-live="polite">{latest && [latest.title, latest.subject, latest.action].filter(Boolean).join(' · ')}</span>
    </Link>
  );
}

export function AlertPanel({ notices, filtered }: { notices: Alerts['list']; filtered: boolean }) {
  const { list, delivery, toggle, read, clear } = useAlerts();
  const { link, session } = useRig();
  useEffect(() => {
    const seen = () => { if (!document.hidden && !filtered) read(); };
    seen();
    document.addEventListener('visibilitychange', seen);
    return () => document.removeEventListener('visibilitychange', seen);
  }, [list, read, filtered]);

  const note = {
    off: 'Show targets and actions on this device while this tab stays connected.',
    asking: 'Check browser permissions.',
    on: 'On for this tab while connected.',
    denied: 'Blocked by browser. Alerts stay here.',
    unavailable: 'Browser alerts unavailable. Alerts stay here.',
  }[delivery];

  return (
    <section className="alert-panel panel" aria-label="Notifications">
      <div className="alert-options">
        <div><h3>Browser alerts</h3><p className="muted">{note}</p></div>
        {delivery !== 'denied' && delivery !== 'unavailable' && <button type="button"
          disabled={delivery === 'asking' || (delivery !== 'on' && (link !== 'live' || !session?.role))}
          onClick={toggle}>{delivery === 'on' ? 'Turn off' : 'Enable'}</button>}
      </div>
      {notices.length > 0 && <>
        <div className="alert-options"><h3>This tab</h3>{!filtered && <button type="button" onClick={clear}>Clear alerts</button>}</div>
        <ol aria-label="Live alerts">
          {notices.map(item => <li key={item.id} className={item.tone}>
            <div>
              <strong>{item.title}</strong> <time className="muted" dateTime={new Date(item.at).toISOString()}>{new Date(item.at).toLocaleTimeString()}</time>
              {item.subject && <p>{item.subject}</p>}
              {item.detail && <p className="muted">{item.detail}</p>}
            </div>
            <Link className="setup-link" to={item.href}>{item.action}</Link>
          </li>)}
        </ol>
      </>}
    </section>
  );
}
