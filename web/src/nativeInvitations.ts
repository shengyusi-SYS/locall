import { invitationKey } from './invitations';

export type SharedInvitation = { id: string; text: string };
const storageKey = 'locall:incoming-invitations';

function unwrap(value: string) {
  value = value.trim();
  try {
    const { searchParams } = new URL(value);
    return searchParams.get('invitation') ?? searchParams.get('invite') ?? value;
  } catch { return value; }
}

// Lives with the bridge so sign-in and UI remounts cannot consume an invitation.
export function createNativeInbox(acknowledge: (ids: string[]) => Promise<void>) {
  const pending = new Map<string, string>();
  const acknowledged = new Set<string>();
  let launchKey: string | undefined;
  const listeners = new Set<(text: string) => void>();
  const shared = new Map<string, string>();

  function remember(text: string, key = invitationKey(text)) {
    if (!key || pending.has(key)) return false;
    pending.set(key, text);
    return true;
  }

  try {
    const saved = JSON.parse(window.sessionStorage.getItem(storageKey) ?? 'null');
    if (Array.isArray(saved?.acknowledged)) {
      for (const id of saved.acknowledged) if (typeof id === 'string') acknowledged.add(id);
    }
    launchKey = saved?.launchKey;
    if (Array.isArray(saved?.pending)) {
      for (const text of saved.pending) if (typeof text === 'string') remember(text);
    }
  } catch { /* WebView storage is optional. */ }

  function persist() {
    try {
      window.sessionStorage.setItem(storageKey, JSON.stringify({ pending: [...pending.values()], launchKey, acknowledged: [...acknowledged] }));
    } catch { /* Keep receiving in memory. */ }
  }

  function deliver(text: string, key: string, open = false) {
    if (remember(text, key)) persist();
    else if (!open || !key) return;
    listeners.forEach((listener) => listener(pending.get(key) ?? text));
  }

  async function clearShares(ids: string[]) {
    if (ids.length) await acknowledge(ids).catch(() => { /* Retry on the next native delivery. */ });
  }

  return {
    // A cached launch URL can replay on WebView reload. A live tap may reopen it.
    launch(value: string) {
      const text = unwrap(value);
      const key = invitationKey(text);
      if (key === launchKey) return;
      launchKey = key;
      deliver(text, key);
    },
    open(value: string) {
      const text = unwrap(value);
      deliver(text, invitationKey(text), true);
    },
    sync(items?: SharedInvitation[]) {
      if (!items) return;
      shared.clear();
      const retry: string[] = [];
      for (const item of items) {
        if (acknowledged.has(item.id)) {
          retry.push(item.id);
          continue;
        }
        const text = unwrap(item.text);
        const key = invitationKey(text);
        shared.set(item.id, key);
        deliver(text, key);
      }
      void clearShares(retry);
    },
    host: {
      getPendingInvitations: async () => [...pending.values()],
      acknowledgeInvitation: async (text: string) => {
        const key = invitationKey(text);
        const ids: string[] = [];
        for (const [id, link] of shared) {
          if (link !== key) continue;
          acknowledged.add(id);
          ids.push(id);
        }
        pending.delete(key);
        persist();
        await clearShares(ids);
      },
      onInvitation(listener: (text: string) => void) {
        listeners.add(listener);
        return () => { listeners.delete(listener); };
      },
    },
  };
}
