import { useState } from 'react';
import { useQueryClient } from '@tanstack/react-query';
import { ApiError } from '../api/client';
import type { components } from '../api/schema';
import type { Entry, RemoteService } from '../api/types';
import { joinService, type JoinInput } from '../joinService';
import { ClientScriptApproval } from './ClientScriptApproval';
import { PortConflictsDialog } from './ServiceControls';
import { useCommand } from './shared';

type JoinRequest = JoinInput & {
  device: string;
  name: string;
  endpoints?: RemoteService['endpoints'];
};
type LocalJoin = Omit<JoinRequest, 'invitation'>;
type PendingJoin = { request: LocalJoin; conflicts?: components['schemas']['PortConflict'][] };

export function useJoinService(onJoined: (request: Pick<LocalJoin, 'peer_id' | 'service_id'>, entries: Entry[]) => void) {
  const client = useQueryClient();
  const [pending, setPending] = useState<PendingJoin>();
  const setReview = (request: LocalJoin) => setPending({ request });
  const close = () => setPending(undefined);
  const join = useCommand(async ({ device, name, endpoints, ...input }: JoinRequest) => {
    const result = await joinService(client, input);
    if (result.status === 'joined') {
      close();
      onJoined(input, result.entries);
    } else {
      setPending({ request: { ...result.request, device, name, endpoints }, conflicts: result.conflicts });
    }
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
