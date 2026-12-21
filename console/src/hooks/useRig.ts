import { createContext, useContext, useSyncExternalStore } from 'react';
import type { RigState, RigStore } from '../api/rig';

export const RigContext = createContext<RigStore | null>(null);

export function useRig(): RigState {
  const store = useContext(RigContext);
  if (!store) throw new Error('useRig needs a RigContext');
  return useSyncExternalStore(store.subscribe, store.getState);
}
