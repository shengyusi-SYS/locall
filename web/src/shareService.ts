import { queryOptions, skipToken, type QueryClient } from '@tanstack/react-query';
import { api, read } from './api/client';
import { nodeQuery, replaceSnapshot, servicesQuery, startForwarding } from './api/queries';
import type { components } from './api/schema';
import type { Device, ProvidedService, Service } from './api/types';

type ServiceInput = components['schemas']['CreateService'];

export async function createService(client: QueryClient, body: ServiceInput) {
  const saved = await read(api.POST('/api/v1/services', { body }));
  await replaceSnapshot(client, servicesQuery.queryKey, (items = []) => items.some((item) => item.id === saved.id)
    ? items : [...items, { ...saved, shared_with: [] }]);
  return saved;
}

export type Recipient = { value: string; label: string; device: Pick<Device, 'pairing_id' | 'guest'> };
type ShareProgress = { service: Service; failed: { recipient: Recipient; error: unknown }[] };

// Keep only identifiers for unfinished grants in the current management session.
export type PendingShare = { serviceId: string; generation: number; peerId: string; pairingId: string };
export const pendingSharesQuery = (nodeId?: string) => queryOptions<PendingShare[]>({
  queryKey: ['pending-shares', nodeId], queryFn: skipToken, gcTime: Infinity,
});

function pendingShare(service: Service, recipient: Recipient): PendingShare {
  return {
    serviceId: service.id, generation: service.target_generation, peerId: recipient.value, pairingId: recipient.device.pairing_id,
  };
}

function recordGrants(client: QueryClient, service: Service, attempted: Recipient[], failed: ShareProgress['failed']) {
  const { queryKey } = pendingSharesQuery(client.getQueryData(nodeQuery.queryKey)?.device_id);
  client.setQueryData(queryKey, (previous = []) => [
    ...previous.filter((item) => item.serviceId !== service.id || !attempted.some(({ value }) => value === item.peerId)),
    ...failed.map(({ recipient }) => pendingShare(service, recipient)),
  ]);
}

function matchRecipients(pending: PendingShare[], service: ProvidedService, devices: Recipient[], peer?: string) {
  const granted = new Set(service.shared_with.map((grant) => grant.peer_id));
  const candidates = devices.filter(({ device, value }) => !device.guest && !granted.has(value));
  const pairings = new Map(candidates.map(({ value, device }) => [value, device.pairing_id]));
  const selected = pending.filter((item) => item.serviceId === service.id && (!peer || item.peerId === peer)
    && pairings.get(item.peerId) === item.pairingId);
  return { candidates, selected };
}

export function unfinishedShares(pending: PendingShare[], service: ProvidedService, devices: Recipient[], peer?: string) {
  return matchRecipients(pending, service, devices, peer).selected;
}

export function selectShare(service: Service, recipients: Recipient[], retry?: PendingShare[]) {
  return { generation: service.target_generation, selected: retry ?? recipients.map((recipient) => pendingShare(service, recipient)) };
}

// A refresh may update a label, but cannot select a new pairing or confirm a replacement target.
export function reviewShare(selection: ReturnType<typeof selectShare>, current: ProvidedService, devices: Recipient[]) {
  const { candidates, selected } = matchRecipients(selection.selected, current, devices);
  const byPeer = new Map(selected.map((item) => [item.peerId, item]));
  const recipients = candidates.filter(({ value }) => byPeer.has(value));
  const changed = selection.generation !== current.target_generation
    || selected.some((item) => item.generation !== current.target_generation);
  const choose = (ids: string[]) => ({
    generation: selection.generation,
    selected: candidates.filter(({ value }) => ids.includes(value)).map((recipient) =>
      byPeer.get(recipient.value) ?? pendingShare(current, recipient)),
  });
  return { candidates, recipients, changed, choose };
}

type LinkOptions = Pick<components['schemas']['CreateShareLink'], 'duration' | 'lan' | 'max_devices'>;

export async function createShareLink(client: QueryClient, service: Service, options: LinkOptions) {
  const body = { ...options, service_id: service.id, target_generation: service.target_generation };
  await startForwarding(client);
  return read(api.POST('/api/v1/share-links', { body }));
}

function grant(service: Service, recipient: Recipient) {
  const path = { service_id: service.id, peer_id: recipient.value };
  const body = { target_generation: service.target_generation, pairing_id: recipient.device.pairing_id };
  return read(api.PUT('/api/v1/services/{service_id}/grants/{peer_id}', { params: { path }, body }));
}

export async function shareService(client: QueryClient, service: Service, pending: Recipient[]) {
  const result: ShareProgress = { service, failed: [] };
  if (!pending.length) return result;
  try {
    await startForwarding(client);
  } catch (error) {
    result.failed = pending.map((recipient) => ({ recipient, error }));
    recordGrants(client, service, pending, result.failed);
    return result;
  }
  const outcomes = await Promise.allSettled(pending.map((recipient) => grant(service, recipient)));
  outcomes.forEach((outcome, index) => {
    if (outcome.status === 'rejected') result.failed.push({ recipient: pending[index], error: outcome.reason });
  });
  recordGrants(client, service, pending, result.failed);
  return result;
}
