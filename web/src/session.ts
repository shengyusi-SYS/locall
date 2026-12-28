import { createContext, useEffect, useState } from 'react';
import { useMutation, useQuery, useQueryClient, type QueryFilters } from '@tanstack/react-query';
import { api, read } from './api/client';
import { replaceSnapshot } from './api/queries';
import type { components } from './api/schema';

type SessionStatus = components['schemas']['SessionStatus'];
const signedOut: SessionStatus = { authenticated: false, local: false };
const sessionKey = ['session'] as const;
export const managementQueries = {
  predicate: (query) => query.queryKey[0] !== sessionKey[0],
} satisfies QueryFilters;

export const LocalManagement = createContext(false);

function localSessionToken() {
  return window.locallHost?.setupToken ?? sessionStorage.getItem('locall.local-token');
}

export type LaunchContext = { invitation: string | null };

export function captureLaunchContext(): LaunchContext | undefined {
  const fragment = new URLSearchParams(window.location.hash.slice(1));
  const token = fragment.get('local-token');
  const invitation = fragment.get('invitation');
  if (!token && !invitation) return;
  if (token) sessionStorage.setItem('locall.local-token', token);
  fragment.delete('local-token');
  fragment.delete('invitation');
  history.replaceState(history.state, '', `${location.pathname}${location.search}${fragment.size ? `#${fragment}` : ''}`);
  return { invitation };
}

export function useManagementSession(launch?: LaunchContext) {
  const client = useQueryClient();
  const [incoming, setIncoming] = useState(launch);
  const session = useQuery({ queryKey: sessionKey, queryFn: ({ signal }) => {
    const token = localSessionToken();
    return token ? read(api.POST('/api/v1/session/local', { body: { token }, signal })) : read(api.GET('/api/v1/session', { signal }));
  }, retry: false });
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
      if (localSessionToken()) void client.invalidateQueries({ queryKey: sessionKey });
    };
    const refresh = () => { void client.invalidateQueries(); };
    window.addEventListener('hashchange', receive);
    window.addEventListener('locall:session-expired', expired);
    window.addEventListener('locall:refresh', refresh);
    return () => {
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
      await replaceSnapshot(client, sessionKey, status ?? signedOut);
      done?.();
    },
  });
}
