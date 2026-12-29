import { createContext, useContext } from 'react';
import type { Notice } from '../alerts';
import type { Delivery } from '../notifications';

export interface Alerts {
  list: Array<Notice & { at: number; id: number }>;
  unread: number;
  delivery: Delivery;
  toggle: () => void;
  clear: () => void;
  read: () => void;
}

export const AlertContext = createContext<Alerts | null>(null);
export function useAlerts() {
  const alerts = useContext(AlertContext);
  if (!alerts) throw Error('Missing alert provider');
  return alerts;
}
