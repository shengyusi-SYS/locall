import { invitationLink, isShareInvitation } from './invitations';

export type SharedInvitation = { id: string; text: string };
const storageKey = 'locall:incoming-invitations';
const maxPending = 32;
const minute = 60_000;

// Shares can wrap the link in a message or a percent-encoded URL parameter.
// Only the link crosses into the UI. The core validates its contents and expiry.
function extract(value: string) {
  // Links are ASCII. A stray % elsewhere in a message must not prevent decoding.
  const link = invitationLink(value.replace(/%[0-7][\da-f]/gi, decodeURIComponent));
  if (!link || (!isShareInvitation(link) && !link.startsWith('locall://invite/v2/'))) return;
  if (link.length - link.lastIndexOf('/') - 1 > 16 * 1024) return;
  return link;
}

// Lives with the bridge so sign-in and UI remounts cannot consume an invitation.
export function createNativeInbox(acknowledge: (ids: string[]) => Promise<void>) {
  const pending = new Map<string, number>();
  const acknowledged = new Set<string>();
  // Capacitor caches the launch URL across WebView reloads. A fresh tap arrives
  // via appUrlOpen, so a session flag suffices without storing a consumed link.
  let checkedLaunch = false;
  const listeners = new Set<(text: string) => void>();
  // Several iOS share records can represent the same invitation.
  let keychain = new Map<string, string[]>();

  function remember(link: string, until?: number) {
    const now = Date.now();
    // Upper bounds from receipt. Pairing lasts ten minutes, shares at most a week.
    const limit = now + (isShareInvitation(link) ? 7 * 24 * 60 : 10) * minute;
    const expires = until === undefined ? limit : Math.min(until, limit);
    if (!(expires > now) || (pending.get(link) ?? 0) > now) return false;
    pending.set(link, expires);
    if (pending.size > maxPending) pending.delete(pending.keys().next().value!);
    return true;
  }

  function persist() {
    const now = Date.now();
    for (const [link, until] of pending) if (until <= now) pending.delete(link);
    // The iOS extension stores its own pending links in the keychain.
    const queue = [...pending].filter(([link]) => !keychain.has(link));
    try {
      window.sessionStorage.setItem(storageKey, JSON.stringify({ pending: queue, checkedLaunch, acknowledged: [...acknowledged] }));
    } catch {
      // A full store must not leave the old share or a consumed link behind.
      try { window.sessionStorage.removeItem(storageKey); } catch { /* Storage is optional. */ }
    }
  }

  try {
    const saved = JSON.parse(window.sessionStorage.getItem(storageKey) ?? 'null');
    if (Array.isArray(saved?.acknowledged)) {
      for (const id of saved.acknowledged) if (typeof id === 'string') acknowledged.add(id);
    }
    checkedLaunch = saved?.checkedLaunch === true || typeof saved?.launchKey === 'string';
    if (Array.isArray(saved?.pending)) {
      for (const item of saved.pending) {
        // Older WebViews stored a whole share and the launch URL. Rewrite both on upgrade.
        const [value, until] = Array.isArray(item) ? item : [item];
        const link = typeof value === 'string' && extract(value);
        if (link) remember(link, until);
      }
    }
  } catch { /* WebView storage is optional. */ }
  persist();

  function deliver(link: string, open = false) {
    if (!remember(link) && !open) return;
    listeners.forEach((listener) => listener(link));
  }

  async function clearShares(ids: string[]) {
    if (ids.length) await acknowledge(ids).catch(() => { /* Retry on the next native delivery. */ });
  }

  return {
    launch(value?: string) {
      if (checkedLaunch) return;
      checkedLaunch = true;
      const link = value && extract(value);
      if (link) deliver(link);
      persist();
    },
    open(value: string) {
      const link = extract(value);
      if (!link) return;
      deliver(link, true);
      persist();
    },
    sync(items?: SharedInvitation[]) {
      // Android has no keychain delivery, but resume still expires its queue.
      if (!items) return persist();
      const next = new Map<string, string[]>();
      const retry: string[] = [];
      const current = new Set(items.map(({ id }) => id));
      for (const id of acknowledged) if (!current.has(id)) acknowledged.delete(id);
      for (const { id, text } of items) {
        const link = extract(text);
        if (!link || acknowledged.has(id)) {
          retry.push(id);
          continue;
        }
        const ids = next.get(link);
        if (ids) ids.push(id);
        else next.set(link, [id]);
      }
      for (const link of keychain.keys()) if (!next.has(link)) pending.delete(link);
      keychain = next;
      for (const link of keychain.keys()) deliver(link);
      persist();
      void clearShares(retry);
    },
    host: {
      getPendingInvitations: async () => {
        persist();
        return [...pending.keys()];
      },
      acknowledgeInvitation: async (text: string) => {
        const key = extract(text);
        if (!key) return;
        const ids = keychain.get(key) ?? [];
        keychain.delete(key);
        for (const id of ids) acknowledged.add(id);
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
