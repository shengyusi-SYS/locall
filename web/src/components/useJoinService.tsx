import { useState } from 'react';
import { useQueryClient } from '@tanstack/react-query';
import { ApiError } from '../api/client';
import type { components } from '../api/schema';
import type { Entry, RemoteService } from '../api/types';
import { joinService, type JoinInput } from '../shareService';
import { ClientScriptApproval } from './ClientScriptApproval';
import { PortConflictsDialog } from './ServiceControls';
import { useCommand } from './shared';

export type JoinRequest = JoinInput & {
  device: string;
  name: string;
  endpoints?: RemoteService['endpoints'];
};
type PendingJoin = { request: JoinRequest; conflicts?: components['schemas']['PortConflict'][] };

export function useJoinService(onJoined: (request: JoinRequest, entries: Entry[]) => void) {
  const client = useQueryClient();
  const [pending, setPending] = useState<PendingJoin>();
  const setReview = (request: JoinRequest) => setPending({ request });
  const close = () => setPending(undefined);
  const join = useCommand(async (request: JoinRequest) => {
    const result = await joinService(client, request);
    if (result.status === 'approval') return setReview(request);
    if (result.status === 'conflict') return setPending({ request, conflicts: result.conflicts });
    close();
    onJoined(request, result.entries);
  });
  const dialogs = pending && (pending.conflicts
    ? <PortConflictsDialog key={JSON.stringify(pending.conflicts)} conflicts={pending.conflicts}
      endpoints={pending.request.endpoints} submitting={join.isPending} error={join.error} onClose={close}
      onSave={(ports) => join.mutate({ ...pending.request, ports }, {
        onError: (error) => {
          if (error instanceof ApiError && error.detail.code === 'ENDPOINT_CHANGED') close();
        },
      })} />
    : <ClientScriptApproval peerId={pending.request.peer_id} serviceId={pending.request.service_id}
      device={pending.request.device} name={pending.request.name} onClose={close}
      onApproved={() => { close(); join.mutate(pending.request); }} />);
  return { join, setReview, dialogs, error: pending ? null : join.error };
}
