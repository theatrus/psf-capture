import type { PairingCode } from './api/types';

/** Whether a page's host is the computer itself, which no phone can reach. */
const isLocal = (host: string) => /^(localhost|127\..*|\[::1\])$/.test(host);

/**
 * The link that signs another device in, or null if none can reach the
 * daemon. A page that came over the network, or through a proxy, is
 * already at an address that works. The code goes behind the `#`, so no
 * request or log on the way carries it.
 */
export function pairingLink({ code, address }: PairingCode, page: Pick<Location, 'hostname' | 'origin' | 'pathname'>) {
  const base = isLocal(page.hostname) ? address : `${page.origin}${page.pathname}`;
  return base && `${base}#/pair/${code}`;
}
