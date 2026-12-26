import { queryOptions, useMutation, useQuery, useQueryClient, type QueryClient } from '@tanstack/react-query';
import { api, read } from './client';

export const nodeQuery = queryOptions({ queryKey: ['node'], queryFn: () => read(api.GET('/api/v1/node')) });
export const entriesQuery = queryOptions({ queryKey: ['entries'], queryFn: () => read(api.GET('/api/v1/entries')) });
export const servicesQuery = queryOptions({ queryKey: ['services'], queryFn: () => read(api.GET('/api/v1/services')) });
export const adaptersQuery = queryOptions({ queryKey: ['adapters'], queryFn: () => read(api.GET('/api/v1/adapters')) });
export const devicesQuery = queryOptions({ queryKey: ['devices'], queryFn: () => read(api.GET('/api/v1/devices')) });
export const linksQuery = queryOptions({
  queryKey: ['links'], queryFn: () => read(api.GET('/api/v1/links')), retry: false, refetchInterval: 5000,
});
export function availablePort(protocol: 'tcp' | 'udp') {
  return read(api.GET('/api/v1/entries/available-port', { params: { query: { protocol } } }));
}
export const settingsQuery = queryOptions({
  queryKey: ['settings'], queryFn: () => read(api.GET('/api/v1/settings')), refetchInterval: 5000,
});
export const pairingsQuery = (query: { pending: true } | { invitation_id?: string }) => queryOptions({
  queryKey: ['pairings', query], queryFn: () => read(api.GET('/api/v1/pairings', { params: { query } })),
});

const directoryKey = (peer?: string) => ['remote-services', peer] as const;
function directory(peer?: string, refresh = false) {
  return read(api.GET('/api/v1/remote-services', { params: { query: { peer_id: peer, refresh } } }));
}

export function useRemoteDirectory(peer: string | undefined, enabled: boolean, refetchInterval: number) {
  const remote = useQuery({
    queryKey: directoryKey(peer), queryFn: () => directory(peer), enabled, refetchInterval, staleTime: 0,
  });
  return { remote, refresh: useRefreshDirectory() };
}

export function useRefreshDirectory() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: (id?: string) => directory(id, true),
    onSuccess: (items, id) => {
      client.setQueryData(directoryKey(id), items);
      // Retrying one device from the all-services view only returns its own services.
      if (id) void client.invalidateQueries({ queryKey: directoryKey(), exact: true });
      void client.invalidateQueries({ queryKey: entriesQuery.queryKey });
    },
    onSettled: () => { void client.invalidateQueries({ queryKey: nodeQuery.queryKey }); },
  });
}

export async function setForwarding(client: QueryClient, enabled: boolean) {
  const node = await read(api.POST(enabled ? '/api/v1/runtime/start' : '/api/v1/runtime/stop'));
  client.setQueryData(nodeQuery.queryKey, node);
  client.setQueryData(settingsQuery.queryKey, (settings) => settings && { ...settings, keep_running: enabled });
}

export async function startForwarding(client: QueryClient) {
  if (client.getQueryData(nodeQuery.queryKey)?.runtime !== 'running') await setForwarding(client, true);
}
