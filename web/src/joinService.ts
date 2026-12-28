import type { QueryClient } from '@tanstack/react-query';
import { ApiError, api, read } from './api/client';
import { entriesQuery, replaceSnapshot, startForwarding, updateEntry } from './api/queries';
import type { components } from './api/schema';

export type JoinInput = components['schemas']['UseService'] & { invitation?: string; resumeId?: string };

export async function joinService(client: QueryClient, { invitation, resumeId, ...request }: JoinInput) {
  await startForwarding(client);
  let result: components['schemas']['UsedServiceView'];
  try {
    if (resumeId) {
      const entry = await updateEntry(client, resumeId, { enabled: true });
      return { status: 'joined' as const, entries: [entry] };
    }
    result = await read(invitation
      ? api.POST('/api/v1/share-links/claim', { body: { invitation, ports: request.ports } })
      : api.POST('/api/v1/entries', { body: request }));
  } catch (error) {
    if (error instanceof ApiError && error.detail.code === 'ADAPTER_APPROVAL_REQUIRED') {
      return { status: 'approval', request: { ...request, resumeId } } as const;
    }
    throw error;
  }
  const { entries, conflicts } = result;
  if (entries.length) {
    const primary = entries.find((entry) => entry.adapter_id && entry.primary);
    await replaceSnapshot(client, entriesQuery.queryKey, (items) => [
      ...(items ?? []).filter((item) => primary
        ? item.peer_id !== primary.peer_id || item.service_id !== primary.service_id
        : !entries.some((entry) => entry.id === item.id)),
      ...entries,
    ]);
  }
  // A program can be shared before it starts listening on its first port.
  return conflicts.length ? { status: 'conflict', conflicts, request } as const : { status: 'joined', entries } as const;
}
