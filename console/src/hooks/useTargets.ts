import { useEffect, useState } from 'react';
import { findTargets } from '../api/client';
import type { Target } from '../api/types';

/** Long enough that a name is not looked up at each letter. */
const PAUSE_MS = 250;

/** What a name may mean, looked up once typing pauses. Null while that is
 *  not known, and when there is no name. */
export function useTargets(name: string): { targets: Target[]; error: string | null } | null {
  const [answer, setAnswer] = useState<{ name: string; targets: Target[]; error: string | null } | null>(null);
  useEffect(() => {
    if (!name) return;
    let current = true;
    const timer = setTimeout(() => {
      findTargets(name).then(
        (targets) => current && setAnswer({ name, targets, error: null }),
        (e: unknown) => current && setAnswer({ name, targets: [], error: e instanceof Error ? e.message : String(e) }),
      );
    }, PAUSE_MS);
    return () => {
      current = false;
      clearTimeout(timer);
    };
  }, [name]);
  // never the answer for an earlier name
  return answer && answer.name === name ? answer : null;
}
