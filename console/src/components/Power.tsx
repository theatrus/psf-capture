import { lazy, Suspense } from 'react';
import type { DeviceSummary } from '../api/types';

const PowerControls = lazy(() => import('./PowerControls'));

export default function Power(props: { device: DeviceSummary; locked?: boolean }) {
  return <Suspense fallback={<span>Reading power…</span>}><PowerControls {...props} /></Suspense>;
}
