import { useEffect, useState } from 'react';
import { editSetupProfile, getSetupProfiles, switchSetupProfile } from '../api/client';
import type { Setup, SetupProfiles, SetupState } from '../api/types';
import { draftOf, type SetupDraft } from '../setup';

export function useNamedSetups(state: SetupState, draft: SetupDraft, setDraft: (d: SetupDraft) => void, clear: () => void) {
  const [book, setBook] = useState<SetupProfiles>();
  const [error, setError] = useState('');
  const [selection, select] = useState('');
  const [name, rename] = useState('');
  const [editing, setEditing] = useState<'create' | 'update'>();
  const [previous, setPrevious] = useState<SetupDraft>();
  const [message, report] = useState('');
  const [confirm, ask] = useState<'switch' | 'remove'>();
  const selected = book?.profiles.find(p => p.name === selection);
  const current = state.setup;
  const same = selected && JSON.stringify(current) === JSON.stringify(selected.setup) && !state.problem;
  const dirty = JSON.stringify(draft) !== JSON.stringify(draftOf(current));

  useEffect(() => {
    if (state.fixed) return;
    let active = true;
    getSetupProfiles().then(
      result => { if (active) setBook(result); },
      (e: unknown) => { if (active) setError(e instanceof Error ? e.message : String(e)); },
    );
    return () => { active = false; };
  }, [state.fixed]);

  function pick(key: string) {
    select(key);
    ask(undefined);
    report('');
  }
  function begin(copy: boolean) {
    if (!book || (!copy && !selected)) return;
    clear();
    setPrevious(draft);
    if (selected && !copy) setDraft(draftOf(selected.setup));
    rename(copy ? '' : selection);
    report('');
    ask(undefined);
    setEditing(copy ? 'create' : 'update');
  }
  function cancel() {
    clear();
    if (previous) setDraft(previous);
    setEditing(undefined);
  }
  async function save(setup: Setup) {
    if (!book || !editing) throw new Error('Choose a saved setup');
    const key = name.trim();
    if (!key) throw new Error('Enter a setup name');
    const result = await editSetupProfile({ revision: book.revision, name: key, action: { kind: editing, setup } });
    setBook(result);
    pick(key);
    report(`Saved · ${key}`);
    setEditing(undefined);
    setDraft(editing === 'update' && previous ? previous : draftOf(current));
  }
  async function remove() {
    if (!book || !selected) return;
    setBook(await editSetupProfile({ revision: book.revision, name: selected.name, action: { kind: 'remove' } }));
    pick('');
    report(`Removed · ${selected.name}`);
  }
  async function activate() {
    if (!book || !selected) throw new Error('Choose a saved setup');
    await switchSetupProfile({ revision: book.revision, name: selected.name, current, saved: selected.setup });
  }
  return { book, error, selection, selected, pick, name, rename, current, same, dirty, editing, message, confirm, ask,
    begin, cancel, save, remove, activate, submit: editing === 'update' ? 'Update setup' : 'Save setup' };
}
