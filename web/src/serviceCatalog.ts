import { t } from './i18n';
import type { Entry, NodeView, ProvidedService, RemoteService, Service, ServiceConnection } from './api/types';
import type { deviceOptions } from './deviceNames';
import { activeFlows, disabledLabel, entryAddress, entryPresentation, entrySummary, formatEndpoint, serviceConnection, serviceConnectionLabel } from './servicePresentation';

export type DeviceOption = ReturnType<typeof deviceOptions>[number];

export interface ServiceSummary {
  name: string;
  description: string;
  address?: string;
  status: string;
  active?: boolean;
  issue?: boolean;
  web: boolean;
}

interface Source {
  key: string;
  peerId: string;
  serviceId: string;
  remote?: RemoteService;
  entries: Entry[];
}

export interface ReceivedService extends Source {
  device: string;
  disabled: boolean;
  primary?: Entry;
  actionEntry?: Entry;
  adapterId?: string;
  needsApproval: boolean;
  missing: RemoteService['endpoints'];
  connection?: ServiceConnection;
  summary: ServiceSummary;
  peerUnavailable: boolean;
}

export interface LocalService {
  service: ProvidedService;
  summary: ServiceSummary;
  action: 'mapping' | 'details';
}

// The same service can be shared by several devices and expose multiple local ports.
export const receivedKey = (peer: string, service: string) => peer + '/' + service;

export function serviceUrl(peer: string, service: string, direction: ServiceConnection['direction']) {
  return '/?' + new URLSearchParams(direction === 'incoming'
    ? { peer, service } : { peer, received: receivedKey(peer, service) });
}

// The directory may contain new ports. Saved entries must also survive a missing directory.
function combine(remote: RemoteService[], entries: Entry[]) {
  const sources = new Map<string, Source>();
  function source(peerId: string, serviceId: string) {
    const key = receivedKey(peerId, serviceId);
    let item = sources.get(key);
    if (!item) {
      item = { key, peerId, serviceId, entries: [] };
      sources.set(key, item);
    }
    return item;
  }
  for (const item of remote) source(item.peer_id, item.id).remote = item;
  for (const entry of entries) source(entry.peer_id, entry.service_id).entries.push(entry);
  return [...sources.values()];
}

function portSummary(entries: Entry[], missing: RemoteService['endpoints'], primary?: Entry) {
  const total = entries.length + missing.length;
  if (entries.length && missing.length) return t('catalog.connected', { connected: entries.length, total });
  if (total > 1) return !entries.length || primary ? t('catalog.ports', { count: total }) : '';
  if (missing.length) return formatEndpoint(missing[0].port, missing[0].protocol);
  return primary?.protocol === 'udp' ? 'UDP' : '';
}

function receivedItem(source: Source, peer: DeviceOption | undefined, scoped: boolean, node?: NodeView): ReceivedService {
  const { entries, remote, serviceId, peerId } = source;
  const first = entries[0];
  const disabled = disabledLabel(first?.service_enabled, first?.provider_enabled ?? remote?.enabled);
  const device = peer?.label ?? first?.peer_name ?? peerId.slice(0, 8);
  const connection = serviceConnection(node, 'outgoing', peerId, serviceId);
  const adapterId = remote?.adapter?.id ?? first?.adapter_id ?? undefined;
  const needsApproval = Boolean(remote?.adapter?.client_digest && !remote.adapter.approved);
  const missing = remote?.endpoints.filter((ep) => !entries.some((entry) => entry.endpoint_id === ep.id)) ?? [];
  const web = entries.filter((e) => e.web_url && entryPresentation(e, node).usable);
  const primary = adapterId ? entries.find((e) => e.primary)
    : entries.length === 1 ? first : web.length === 1 ? web[0] : undefined;
  const actionEntry = primary ?? (adapterId ? first : undefined);
  const available = missing.some((ep) => ep.state === 'ready');
  const mapping = missing.some((ep) => ep.state === 'needs_mapping');
  const peerUnavailable = entries.length > 0 && entries.every((entry) => ['reconnecting', 'disconnected'].includes(entry.access));
  const issue = entries.some((entry) => entry.enabled && entryPresentation(entry, node).issue);
  const readyLabel = connection?.active_flows ? serviceConnectionLabel(connection, true) : scoped ? t('entry.ready') : '';
  const ports = adapterId ? t('service.channels', { count: remote?.endpoints.length ?? entries.length }) : portSummary(entries, missing, primary);
  const summary: ServiceSummary = {
    name: remote?.name ?? first?.service_name ?? first?.endpoint_name ?? t('catalog.service', { id: serviceId.slice(0, 8) }),
    description: [!scoped && device, ports].filter(Boolean).join(' · '),
    address: primary ? entryAddress(primary) : (!adapterId && first ? t('catalog.entries', { count: entries.length }) : undefined),
    web: Boolean(entries.some((entry) => entry.web_url) || missing.some((ep) => ep.web_url)),
    status: disabled || (first ? entrySummary(entries, node, readyLabel) : needsApproval ? t('adapter.pending')
      : available ? t('catalog.new') : mapping ? t('catalog.waiting') : t('entry.waiting')),
    active: !disabled && !!activeFlows(connection),
    issue: !disabled && (issue || (!first && mapping && !available)),
  };
  return { ...source, device, disabled: !!disabled, primary, actionEntry, adapterId, needsApproval, missing, connection, summary, peerUnavailable };
}

type ServiceStatus = {
  enabled?: boolean;
  endpoints: Pick<Service['endpoints'][number], 'state'>[];
};

export function localServiceIssue({ enabled, endpoints }: ServiceStatus) {
  if (enabled === false) return { issue: '', action: 'details' } as const;
  const ready = endpoints.filter((ep) => ep.state === 'ready').length;
  const mapping = endpoints.some((ep) => ep.state === 'needs_mapping');
  const issue = mapping ? t('catalog.confirm') : !ready ? t('service.waiting')
    : ready < endpoints.length ? t('catalog.ready', { ready, total: endpoints.length }) : '';
  return { issue, action: mapping ? 'mapping' : 'details' } as const;
}

function localItem(service: ProvidedService, peerId: string | undefined, node?: NodeView): LocalService {
  const { endpoints, shared_with: users } = service;
  const active = users.filter(({ peer_id }) => service.enabled !== false && (!peerId || peerId === peer_id)
    && activeFlows(serviceConnection(node, 'incoming', peer_id, service.id)));
  const { issue, action } = localServiceIssue(service);
  const usage = peerId ? t(active.length ? 'catalog.active' : 'catalog.shared')
    : users.length ? [t('catalog.devices', { count: users.length }), active.length && t('catalog.using', { count: active.length })].filter(Boolean).join(' · ')
      : t('catalog.private');
  return {
    service,
    action,
    summary: {
      name: service.name,
      description: usage,
      web: endpoints.some((ep) => ep.web_url),
      address: endpoints.length === 1 ? endpoints[0].target
        : endpoints.length ? t(service.adapter ? 'service.channels' : 'catalog.ports', { count: endpoints.length }) : undefined,
      status: disabledLabel(service.enabled) || issue, issue: Boolean(issue), active: Boolean(active.length),
    },
  };
}

export function serviceCatalog(data: {
  entries: Entry[]; remote: RemoteService[]; services: ProvidedService[]; devices: DeviceOption[];
  node?: NodeView; peer?: string; search: string;
}) {
  const { entries, remote, services, devices, node, peer } = data;
  const names = new Map(devices.map((option) => [option.value, option]));
  const term = data.search.trim().toLowerCase();
  const matches = (...values: (string | number | null | undefined)[]) => !term || values.some((value) => String(value ?? '').toLowerCase().includes(term));
  const catalog = combine(peer ? remote.filter((item) => item.peer_id === peer) : remote, peer ? entries.filter((entry) => entry.peer_id === peer) : entries)
    .map((item) => receivedItem(item, names.get(item.peerId), !!peer, node));
  const received = catalog
    .filter(({ summary, device, entries, remote, peerId, adapterId }) => matches(summary.name, device, names.get(peerId)?.device.reported_name, adapterId)
      || entries.some((e) => matches(e.endpoint_name, e.listen_addr, e.web_url, e.protocol))
      || remote?.endpoints.some((ep) => matches(ep.name, ep.port, ep.web_url, ep.protocol)));
  const provided = services
    .filter((item) => !peer || item.shared_with.some((user) => user.peer_id === peer))
    .filter((item) => matches(item.name, item.program?.executable, item.program?.directory)
      || item.endpoints.some((ep) => matches(ep.target, ep.name, ep.web_url, ep.protocol))
      || item.shared_with.some((user) => matches(user.name, names.get(user.peer_id)?.device.reported_name)))
    .map((item) => localItem(item, peer, node));
  return { received, provided, catalog };
}
