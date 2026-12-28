import { queryOptions, useMutation, useQuery, useQueryClient, type QueryClient, type QueryKey } from '@tanstack/react-query';
import { pairingFinished } from '../pairingTask';
import { api, read } from './client';
import type { components } from './schema';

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
export const hostingQuery = queryOptions({ queryKey: ['hosting'], queryFn: ({ signal }) => read(api.GET('/api/v1/hosting', { signal })) });
export const pairingsQuery = (query: { pending: true } | { invitation_id?: string }) => queryOptions({
  queryKey: ['pairings', query], queryFn: () => read(api.GET('/api/v1/pairings', { params: { query } })),
});

export const pairingQuery = (id: string) => queryOptions({
  queryKey: ['pairing', id],
  queryFn: ({ signal }) => read(api.GET('/api/v1/pairings/{pairing_id}', { params: { path: { pairing_id: id } }, signal })),
  refetchInterval: (query) => pairingFinished(query.state.data) ? false : 2000,
});

export async function confirmPairing(client: QueryClient, id: string) {
  await startForwarding(client);
  const { queryKey } = pairingQuery(id);
  const previous = client.getQueryData(queryKey);
  const result = await read(api.POST('/api/v1/pairings/{pairing_id}/confirm', { params: { path: { pairing_id: id } } }));
  await cancelSnapshots(client, queryKey);
  // Keep progress observed by polling. The command refreshes the session on settle.
  const current = client.getQueryData(queryKey);
  if (!pairingFinished(current) && (current === previous || pairingFinished(result))) {
    client.setQueryData(queryKey, result);
  }
}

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
    onSuccess: async (items, id) => {
      const key = directoryKey(id);
      await replaceSnapshot(client, key, items);
      // Retrying one device from the all-services view only returns its own services.
      if (id) void client.invalidateQueries({ queryKey: directoryKey(), exact: true });
      void client.invalidateQueries({ queryKey: entriesQuery.queryKey });
    },
    onSettled: () => { void client.invalidateQueries({ queryKey: nodeQuery.queryKey }); },
  });
}

// Only cancel stale reads after a successful write. A failed command leaves polling intact.
async function cancelSnapshots(client: QueryClient, ...keys: QueryKey[]) {
  await Promise.all(keys.map((queryKey) => client.cancelQueries({ queryKey, exact: true })));
}

export async function replaceSnapshot<T = unknown, Key extends QueryKey = QueryKey>(
  client: QueryClient, key: Key, update: Parameters<typeof client.setQueryData<T, Key>>[1],
) {
  await cancelSnapshots(client, key);
  client.setQueryData<T, Key>(key, update);
}

export async function saveDevice(client: QueryClient, peer_id: string, change: components['schemas']['UpdateDevice'] | { addresses: string[] }) {
  const params = { path: { peer_id } };
  const updated = 'addresses' in change
    ? await read(api.PUT('/api/v1/devices/{peer_id}/addresses', { params, body: change.addresses }))
    : await read(api.PATCH('/api/v1/devices/{peer_id}', { params, body: change }));
  const rename = 'alias' in change;
  await cancelSnapshots(client, devicesQuery.queryKey, ...(rename ? [entriesQuery.queryKey] : []));
  client.setQueryData(devicesQuery.queryKey, (items) => items?.map((item) => item.peer_id === peer_id ? updated : item));
  if (rename) client.setQueryData(entriesQuery.queryKey, (entries) =>
    entries?.map((entry) => entry.peer_id === peer_id ? { ...entry, peer_name: updated.name } : entry));
}

export async function updateEntry(client: QueryClient, id: string, body: components['schemas']['UpdateEntry']) {
  const entry = await read(api.PATCH('/api/v1/entries/{entry_id}', { params: { path: { entry_id: id } }, body }));
  // The command refreshes adapter entries as a group. A single row is only authoritative for an independent entry.
  if (!entry.adapter_id) {
    await replaceSnapshot(client, entriesQuery.queryKey, (items) => items?.map((item) => item.id === id ? entry : item));
  }
  return entry;
}

export async function saveSettings(client: QueryClient, body: components['schemas']['UpdateSettings']) {
  const saved = await read(api.PATCH('/api/v1/settings', { body }));
  const rename = body.node_name != null;
  await cancelSnapshots(client, settingsQuery.queryKey, ...(rename ? [nodeQuery.queryKey] : []));
  client.setQueryData(settingsQuery.queryKey, saved);
  if (rename) client.setQueryData(nodeQuery.queryKey, (node) => node && { ...node, name: saved.node_name });
  return saved;
}

export async function setStartup(client: QueryClient, enabled: boolean) {
  const hosting = await read(api.PATCH('/api/v1/hosting', { body: { enabled } }));
  await replaceSnapshot(client, hostingQuery.queryKey, hosting);
}

async function runtimeCommand(client: QueryClient, command: 'start' | 'stop' | 'restart') {
  const node = await read(api.POST(`/api/v1/runtime/${command}` as const));
  await cancelSnapshots(client, nodeQuery.queryKey, settingsQuery.queryKey);
  client.setQueryData(nodeQuery.queryKey, node);
  client.setQueryData(settingsQuery.queryKey, (current) => current && ({
    ...current,
    keep_running: command === 'restart' ? current.keep_running : node.runtime !== 'stopped',
    network_pending: node.network_pending, active_transport: node.active_transport, active_egress: node.active_egress, mobile_network: node.mobile_network,
  }));
  return node;
}

export function setForwarding(client: QueryClient, enabled: boolean) {
  return runtimeCommand(client, enabled ? 'start' : 'stop');
}

export function restartForwarding(client: QueryClient) {
  return runtimeCommand(client, 'restart');
}

/** Actions that need a connection can offer to start a paused node. */
export function forwardingAction(runtime?: components['schemas']['NodeView']['runtime']) {
  if (runtime === 'running') return 'continue';
  if (runtime === 'stopped' || runtime === 'failed') return 'start';
}

export async function startForwarding(client: QueryClient) {
  const runtime = client.getQueryData(nodeQuery.queryKey)?.runtime;
  if (!runtime || forwardingAction(runtime) === 'start') await setForwarding(client, true);
}
