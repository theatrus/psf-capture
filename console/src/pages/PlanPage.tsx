import { useState } from 'react';
import { pairDirector, refreshDirector, setDirector, unpairDirector } from '../api/client';
import type { DirectorLink, DirectorPlan, DirectorState, EquipmentReport } from '../api/types';
import { dms, duration, hms } from '../format';
import { useMayConfigure, useMayOperate, useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';
import { hasWheel, planDraft, planSettings, progressOf, targetsOf } from '../plan';

function Trouble({ error }: { error: string | null }) {
  return error ? (
    <p className="command-error" role="alert">
      {error}
    </p>
  ) : null;
}

function PairForm() {
  const [address, setAddress] = useState('');
  const [code, setCode] = useState('');
  const { sending, error, send } = useSend();
  return (
    <form
      className="controls"
      aria-label="Pair with PSF Guard"
      onSubmit={(event) => {
        event.preventDefault();
        void send(() => pairDirector({ address, code }));
      }}
    >
      <label>
        PSF Guard’s address
        <input
          type="text"
          inputMode="url"
          autoComplete="off"
          autoCapitalize="none"
          spellCheck={false}
          placeholder="http://192.168.1.30:3000"
          value={address}
          onChange={(e) => setAddress(e.target.value)}
        />
      </label>
      <label>
        Pairing code
        <input
          type="text"
          autoComplete="off"
          autoCapitalize="none"
          spellCheck={false}
          placeholder="psfdpt_…"
          value={code}
          onChange={(e) => setCode(e.target.value)}
        />
      </label>
      <div className="row">
        <button type="submit" className="primary" disabled={sending || !address.trim() || !code.trim()}>
          {sending ? 'Pairing…' : 'Pair'}
        </button>
      </div>
      <p className="muted">
        In PSF Guard, open this rig’s setup, then Plugins, and generate a Director pairing code. It works once, for an
        hour. Nothing moves when a plan arrives.
      </p>
      <Trouble error={error} />
    </form>
  );
}

function reportText(report: EquipmentReport): { text: string; attention: boolean } {
  switch (report.standing) {
    case 'taken':
      return { text: 'PSF Guard plans for what this rig has', attention: false };
    case 'offered':
      return { text: 'Another program runs this rig for PSF Guard. Accept this one’s equipment there', attention: true };
    case 'waiting':
      return { text: `Not told yet. ${report.reason}`, attention: true };
  }
}

function LinkPart({ link }: { link: DirectorLink }) {
  const mayOperate = useMayOperate();
  const mayConfigure = useMayConfigure();
  const [asking, setAsking] = useState(false);
  const { sending, error, send } = useSend();
  const report = reportText(link.report);
  return (
    <section className="controls" aria-label="PSF Guard">
      {link.problem && (
        <p className="notice notice-warning" role="alert">
          {link.problem}
        </p>
      )}
      <dl className="frame-facts">
        <div>
          <dt>PSF Guard</dt>
          <dd>{link.address}</dd>
        </div>
        <div>
          <dt>Last answer</dt>
          <dd>{link.reached_at_ms === null ? 'None yet' : new Date(link.reached_at_ms).toLocaleString()}</dd>
        </div>
        <div>
          <dt>Equipment</dt>
          <dd className={report.attention ? 'attention' : undefined}>{report.text}</dd>
        </div>
      </dl>
      {link.in_the_open && (
        <p className="attention">Nothing encrypts what goes there, so use a network you trust.</p>
      )}
      <div className="row">
        {mayOperate && (
          <button type="button" disabled={sending} onClick={() => void send(refreshDirector)}>
            Ask for the plan now
          </button>
        )}
        {mayConfigure && !asking && (
          <button type="button" disabled={sending} onClick={() => setAsking(true)}>
            Unpair
          </button>
        )}
        {asking && (
          <>
            <button type="button" disabled={sending} onClick={() => void send(unpairDirector)}>
              Yes, unpair
            </button>
            <button type="button" onClick={() => setAsking(false)}>
              Keep it
            </button>
          </>
        )}
      </div>
      {asking && (
        <p className="muted">
          The rig then gets no more plans until it is paired again, with a new code. Remove it from PSF Guard’s list of
          plugins too.
        </p>
      )}
      {/* a refusal to refresh shows above already */}
      <Trouble error={error === link.problem ? null : error} />
    </section>
  );
}

function Plan({ plan }: { plan: DirectorPlan }) {
  const targets = targetsOf(plan);
  return (
    <section className="plan" aria-label="The plan">
      {targets.map(({ key, goals }) => (
        <article key={key}>
          <h3>{goals[0].target}</h3>
          <p className="muted">
            {goals[0].project && `${goals[0].project}, `}
            {hms(goals[0].ra_hours)}, {dms(goals[0].dec_degrees)}
            {goals[0].moves && ', moving'}
          </p>
          {goals[0].problem && <p className="attention">{goals[0].problem}.</p>}
          <table className="run-table">
            <thead>
              <tr>
                <th scope="col">Frames</th>
                <th scope="col">Accepted</th>
              </tr>
            </thead>
            <tbody>
              {goals.map((goal) => (
                <tr key={goal.id}>
                  <td>
                    {goal.filter}, {duration(goal.seconds)}
                    {goal.gain !== null && `, gain ${goal.gain}`}
                  </td>
                  <td>{progressOf(goal)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </article>
      ))}
      {plan.left_out.length > 0 && (
        <details open={!targets.length}>
          <summary>PSF Guard left {plan.left_out.length} out</summary>
          <ul>
            {plan.left_out.map((why) => (
              <li key={why}>{why}</li>
            ))}
          </ul>
        </details>
      )}
      <p className="muted">
        Made {new Date(plan.issued_at_ms).toLocaleString()}, and good until{' '}
        {new Date(plan.expires_at_ms).toLocaleString()}
      </p>
    </section>
  );
}

function SettingsForm({ director }: { director: DirectorState }) {
  const { devices } = useRig();
  const [draft, setDraft] = useState(() => planDraft(director.settings));
  const { sending, error, send } = useSend();
  const settings = planSettings(draft);
  const cameras = devices.filter((d) => d.class === 'camera');
  const change = (to: Partial<typeof draft>) => setDraft({ ...draft, ...to });
  return (
    <form
      className="controls"
      aria-label="Settings for plans"
      onSubmit={(event) => {
        event.preventDefault();
        if (settings) void send(() => setDirector(settings));
      }}
    >
      <div className="row">
        <label>
          Camera
          <select value={draft.camera} onChange={(e) => change({ camera: e.target.value })}>
            <option value="">The best equipped</option>
            {cameras.map((c) => (
              <option key={c.id} value={c.id}>
                {c.name}
              </option>
            ))}
          </select>
        </label>
        {!hasWheel(devices, draft.camera || director.camera) && (
          <label>
            Its filter
            <input
              type="text"
              autoComplete="off"
              placeholder="None"
              value={draft.filter}
              onChange={(e) => change({ filter: e.target.value })}
            />
          </label>
        )}
        <label>
          Gain
          <input type="number" inputMode="numeric" value={draft.gain} onChange={(e) => change({ gain: e.target.value })} />
        </label>
        <label>
          Offset
          <input
            type="number"
            inputMode="numeric"
            value={draft.offset}
            onChange={(e) => change({ offset: e.target.value })}
          />
        </label>
      </div>
      <p className="muted">The gain and the offset are for frames whose plan leaves them to the camera. Left empty, they become what the camera is set to now.</p>
      <div className="row">
        <button type="submit" disabled={sending || !settings}>
          Save
        </button>
      </div>
      <Trouble error={error} />
    </form>
  );
}

/** What PSF Guard plans for the rig, and the tie to it. */
export default function PlanPage() {
  const { director, loaded } = useRig();
  const mayConfigure = useMayConfigure();
  if (!director || !loaded) return <p className="empty">Waiting for the daemon.</p>;
  const { link, plan, no_plan: why, settings } = director;
  return (
    <div className="focus-page">
      {link ? (
        <>
          {plan ? <Plan plan={plan} /> : <p className="empty">{why ?? 'There is no plan yet.'}</p>}
          <LinkPart link={link} />
          {mayConfigure && (
            <details className="plan-settings">
              <summary>Settings</summary>
              <SettingsForm key={JSON.stringify(settings)} director={director} />
            </details>
          )}
        </>
      ) : (
        <>
          <p>PSF Guard plans what to take: which targets, through which filters, and how many frames of each.</p>
          {mayConfigure ? <PairForm /> : <p className="empty">Someone who may change the rig has to pair it first.</p>}
        </>
      )}
    </div>
  );
}
