import { createContext, useContext, useSyncExternalStore } from 'react';
import type { RigState, RigStore } from '../api/rig';

export const RigContext = createContext<RigStore | null>(null);

export function useRigStore(): RigStore {
  const store = useContext(RigContext);
  if (!store) throw new Error('useRig needs a RigContext');
  return store;
}

/** Whether to offer commands. The daemon decides again on each one. */
export const useMayOperate = () => useRig().session?.role !== 'view';

/** Whether to offer a change of the equipment. */
export const useMayConfigure = () => useRig().session?.role === 'configure';

export function useRecoveryHold() {
  const phase = useRig().recovery?.phase;
  return phase === 'checking' || phase === 'review' || phase === 'blocked';
}

export function useRig(): RigState {
  const store = useRigStore();
  return useSyncExternalStore(store.subscribe, store.getState);
}
