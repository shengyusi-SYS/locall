import { createContext, useEffect, useState } from 'react';
import { useMutation, useQuery, useQueryClient, type QueryFilters } from '@tanstack/react-query';
import { api, ApiError, bindingKey, read, storeBinding } from './api/client';
import { replaceSnapshot } from './api/queries';
import type { components } from './api/schema';

type SessionStatus = components['schemas']['SessionStatus'];
const signedOut: SessionStatus = { authenticated: false, local: false };
const sessionKey = ['session'] as const;
export const managementQueries = {
  predicate: (query) => query.queryKey[0] !== sessionKey[0],
} satisfies QueryFilters;

export const LocalManagement = createContext(false);

// Launch tickets are short-lived and single-use. Keep them out of React state
// and let React Query share the exchange across StrictMode remounts.
let launchTicket: string | null = null;

async function loadSession() {
  const token = window.locallHost?.setupToken ?? launchTicket;
  launchTicket = null;
  if (token) {
    try {
      return await read(api.POST('/api/v1/session/local', { body: { token } }));
    } catch (error) {
      // A restored or expired link can still open an existing session.
      if (window.locallHost || !(error instanceof ApiError) || error.status !== 403) throw error;
    }
  }
  return read(api.GET('/api/v1/session'));
}

export type LaunchContext = { invitation: string | null };

export function captureLaunchContext(): LaunchContext | undefined {
  const fragment = new URLSearchParams(window.location.hash.slice(1));
  const dev = import.meta.env.DEV ? document.querySelector<HTMLMetaElement>('meta[name="locall-launch"]') : null;
  const ticket = fragment.get('launch') ?? dev?.content;
  dev?.remove();
  const invitation = fragment.get('invitation');
  try { sessionStorage.removeItem('locall.local-token'); } catch { /* 0.2.0 cleanup */ }
  if (!ticket && !invitation && !fragment.has('local-token')) return;
  if (ticket) launchTicket = ticket;
  fragment.delete('launch');
  fragment.delete('local-token');
  fragment.delete('invitation');
  history.replaceState(history.state, '', `${location.pathname}${location.search}${fragment.size ? `#${fragment}` : ''}`);
  return { invitation };
}

export function useManagementSession(launch?: LaunchContext) {
  const client = useQueryClient();
  const [incoming, setIncoming] = useState(launch);
  const session = useQuery({ queryKey: sessionKey, queryFn: loadSession, retry: false });
  const authenticated = session.data?.authenticated;
  useEffect(() => {
    if (authenticated === false) client.removeQueries(managementQueries);
  }, [client, authenticated]);
  useEffect(() => {
    const receive = () => {
      const context = captureLaunchContext();
      if (!context) return;
      setIncoming(context);
      void client.invalidateQueries({ queryKey: sessionKey });
    };
    const expired = async () => {
      await replaceSnapshot(client, sessionKey, signedOut);
      if (window.locallHost?.setupToken) void client.invalidateQueries({ queryKey: sessionKey });
    };
    const refresh = () => { void client.invalidateQueries(); };
    const sync = (event: StorageEvent) => {
      if (event.key === bindingKey || event.key === null) void client.invalidateQueries({ queryKey: sessionKey });
    };
    window.addEventListener('storage', sync);
    window.addEventListener('hashchange', receive);
    window.addEventListener('locall:session-expired', expired);
    window.addEventListener('locall:refresh', refresh);
    return () => {
      window.removeEventListener('storage', sync);
      window.removeEventListener('hashchange', receive);
      window.removeEventListener('locall:session-expired', expired);
      window.removeEventListener('locall:refresh', refresh);
    };
  }, [client]);
  return { session, incoming };
}

export function useSessionChange(request: () => Promise<SessionStatus | void>, done?: () => void) {
  const client = useQueryClient();
  return useMutation({
    mutationFn: request,
    onSuccess: async (status) => {
      if (!status?.authenticated) storeBinding(null);
      await replaceSnapshot(client, sessionKey, status ?? signedOut);
      done?.();
    },
  });
}
