import { useState } from 'react';
import type { AutofocusRequest } from '../api/types';
import { useRig } from './useRig';

type Settings = { seconds: string; step: string; side: string; save: boolean };

/** Start from the queued sweep, last sweep or configured trigger settings. Edits here
 * don't change automatic triggers. */
export function useFocusSettings(camera: string, queued?: AutofocusRequest) {
  const { autofocus, triggers, devices } = useRig();
  const last = queued?.camera === camera ? queued
    : autofocus?.request.camera === camera ? autofocus.request
    : triggers.find((t) => t.request.camera === camera)?.request;
  const path = devices.find((d) => d.id === camera)?.looks_through;
  const focuser = devices.find((d) => d.class === 'focuser' && path?.includes(d.id))?.state;
  const maxStep = focuser?.class === 'focuser' ? focuser.max_position : 2147483647;
  const [edits, setEdits] = useState<Record<string, Settings>>({});
  const fields = edits[camera] ?? {
    seconds: String(last?.seconds ?? 2),
    step: String(last?.step ?? 100),
    side: String(last?.side ?? 4),
    save: last?.save ?? true,
  };
  const change = (to: Partial<Settings>) => setEdits({ ...edits, [camera]: { ...fields, ...to } });
  const { seconds, step, side, save } = fields;
  const request = { camera, seconds: Number(seconds), step: Number(step), side: Number(side), save };
  let problem: string | null = null;
  if (!(request.seconds > 0 && request.seconds <= 60)) problem = 'Use up to 60 s';
  else if (!Number.isInteger(request.step) || request.step < 1 || request.step > maxStep) problem = `Step size 1–${maxStep}`;
  else if (!Number.isInteger(request.side) || request.side < 3 || request.side > 10) problem = 'Use 3–10 points per side';
  return { fields, change, request, problem, maxStep };
}
