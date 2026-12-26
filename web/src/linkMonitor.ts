import type { Entry, LinkCheck, LinkHistory, LinkReport, LivePath, ProvidedService, ServiceConnection, Station } from './api/types';

export const sampleInterval = 3_000;

export interface ServiceLink {
  id: string;
  direction: ServiceConnection['direction'];
  name: string;
  mode?: ServiceConnection['link_mode'];
  entry?: Entry;
  connection?: ServiceConnection;
}

// Testing uses the connection to the provider even if a local port is busy.
export function canMeasure(entry: Entry) {
  return entry.enabled && entry.access !== 'revoked' && entry.access !== 'pairing_required';
}

export function preferLinkEntry(a: Entry, b: Entry) {
  if (a.enabled !== b.enabled) return a.enabled ? a : b;
  if (canMeasure(a) !== canMeasure(b)) return canMeasure(a) ? a : b;
  if ((a.status === 'listening') !== (b.status === 'listening')) return a.status === 'listening' ? a : b;
  return b.primary && !a.primary ? b : a;
}

// Entries for different ports of a service share one path, but incoming and
// outgoing sessions and two providers using the same service ID do not.
export function serviceLinks(peer: string, entries: Entry[], services: ProvidedService[], connections: ServiceConnection[]) {
  const links = new Map<string, ServiceLink>();
  for (const entry of entries) {
    if (entry.peer_id !== peer) continue;
    const key = 'outgoing/' + entry.service_id;
    const old = links.get(key)?.entry;
    if (old && preferLinkEntry(old, entry) === old) continue;
    links.set(key, { id: entry.service_id, direction: 'outgoing', name: entry.service_name || entry.service_id.slice(0, 8),
      mode: entry.link_mode, entry });
  }
  for (const service of services) {
    if (service.shared_with.some((user) => user.peer_id === peer)) {
      links.set('incoming/' + service.id, { id: service.id, direction: 'incoming', name: service.name, mode: service.link_mode });
    }
  }
  for (const connection of connections) {
    if (connection.peer_id !== peer) continue;
    const { direction, service_id: id } = connection;
    const key = direction + '/' + id;
    const link = links.get(key) ?? { direction, id, name: id.slice(0, 8) };
    links.set(key, { ...link, mode: connection.link_mode ?? link.mode, connection });
  }
  return Array.from(links.values());
}

// An open QUIC path need not be eligible for this service. A TCP carrier
// belongs to the peer, so it alone cannot establish that this path is open.
export function pathChoices(history: LinkHistory, service?: ServiceLink) {
  const kinds: LivePath['path'][] = ['direct', 'tcp', 'relay'];
  const mode = history.routing?.mode ?? service?.mode;
  const required = mode === 'udp' ? 'direct' : mode;
  return kinds.map((kind) => {
    const paths = history.open_paths.filter((p) => p.route.path === kind);
    const selected = paths.find((p) => p.selected);
    const excluded = required && required !== 'auto' && kind !== required;
    const state = selected ? 'selected' : !service && kind === 'tcp' ? 'servicesOnly' : excluded ? 'excluded'
      : paths.length ? 'available' : 'notOpen';
    return { kind, paths, selected, state } as const;
  });
}

const tcpSteps = [
  ['exchange_ms', 'tcpExchange'], ['sync_ms', 'tcpSync'],
  ['connect_ms', 'tcpConnect'], ['validate_ms', 'tcpValidate'],
] as const;

export function tcpDetails(attempt: NonNullable<LinkHistory['tcp_attempt']>, carrier: LinkHistory['tcp_carrier']) {
  const timings = tcpSteps.flatMap(([key, label]) => {
    const ms = attempt.timings[key];
    return ms == null ? [] : [{ label, ms }];
  });
  // A connected socket can still lose the race during the handshake.
  const selected = carrier === 'ready' && attempt.stage !== 'skipped' ? attempt.ip_version : null;
  const families = attempt.families.map((family) => ({
    ...family, superseded: !family.error && selected != null && selected !== family.ip_version,
  }));
  return { timings, families };
}

export function stationGroup(kind: Station['kind']) {
  if (kind === 'relay') return 'relays';
  if (kind === 'pkarr_publish' || kind === 'pkarr_lookup' || kind === 'dns_lookup') return 'discovery';
  return 'probes';
}

export function stationIssue(status: Station['status']) {
  return ['timed_out', 'denied', 'missing', 'invalid_record', 'resolve_failed', 'incompatible', 'failed', 'disconnected', 'no_address'].includes(status);
}

export function preferredService(connections: ServiceConnection[], peer?: string) {
  let active: ServiceConnection | undefined;
  for (const link of connections) {
    if (peer && link.peer_id !== peer) continue;
    if (link.active_flows > (active?.active_flows ?? 0)) active = link;
  }
  return active;
}

export function monitorUrl(peer: string, service?: Pick<ServiceConnection, 'direction' | 'service_id'>) {
  const params = new URLSearchParams({ peer });
  if (service) {
    params.set('direction', service.direction);
    params.set('service', service.service_id);
  }
  return '/links?' + params;
}

export function workspaceMonitorUrl(params: URLSearchParams, connections: ServiceConnection[]) {
  const [provider, received] = params.get('received')?.split('/') ?? [];
  if (provider && received) return monitorUrl(provider, { direction: 'outgoing', service_id: received });
  const peer = params.get('peer');
  const service = params.get('service');
  if (service) {
    const links = connections.filter((link) => link.direction === 'incoming' && link.service_id === service);
    const recipient = params.get('recipient') || peer || preferredService(links)?.peer_id || links[0]?.peer_id;
    if (recipient) return monitorUrl(recipient, { direction: 'incoming', service_id: service });
  }
  return peer ? monitorUrl(peer, preferredService(connections, peer)) : '/links';
}

export function discoveryState(check: LinkCheck['remote']) {
  if (!check.enabled) return 'disabled';
  if (check.relay_hosts.length || check.has_direct_hints) return 'found';
  if (check.records) return 'empty';
  if (check.timed_out) return 'timedOut';
  if (check.failures) return 'failed';
  if (check.missing) return 'missing';
  return 'noResult';
}

export function diagnosis(check: LinkCheck, report: LinkReport) {
  if (check.fixed_addresses.some((item) => item.state === 'identity_mismatch')) return 'fixedMismatch';
  if (!check.directory_error) {
    if ([check.local, check.remote].some((side) => side.enabled && discoveryState(side) !== 'found')) return 'directoryPartial';
    return 'directoryOk';
  }
  if (!['CONNECT_TIMEOUT', 'PEER_UNAVAILABLE'].includes(check.directory_error.code)) return 'directoryError';
  if (check.proxy !== 'disabled' && check.proxy !== 'reachable') return 'proxyProblem';
  if (report.relays.length && !report.relays.some((r) => r.health === 'connected')) return 'homeProblem';
  const remote = discoveryState(check.remote);
  if (remote === 'empty' || remote === 'missing') return 'remoteMissing';
  if (remote === 'failed' || remote === 'timedOut' || remote === 'noResult') return 'lookupProblem';
  if (remote === 'disabled') return 'hintsOnly';
  return 'dialProblem';
}
