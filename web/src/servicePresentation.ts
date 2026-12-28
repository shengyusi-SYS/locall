import { t, formats } from './i18n';
import type { ParseKeys } from 'i18next';
import type { components } from './api/schema';
import type { Entry, InstalledAdapter, LocalEgress, NodeView, Protocol, ServiceConnection } from './api/types';

type EntryAction = 'resume' | 'port' | 'retry' | 'review' | 'device' | 'remove' | 'connect';
interface EntryPresentation<Issue = string> {
  usable: boolean;
  issue?: Issue;
  action?: EntryAction;
}

const pathLabels: Record<components['schemas']['ConnectionPath'], ParseKeys> = {
  direct: 'link.udp',
  relay: 'link.relay',
  tcp: 'link.tcp',
};

export const congestionLabels: Record<components['schemas']['Congestion'], string> = {
  get auto() { return t('common.auto'); }, cubic: 'CUBIC', bbr3: 'BBRv3', brutal: 'Brutal',
};

export function senderLabel(sender: components['schemas']['SendProfile']) {
  return sender.congestion === 'brutal' ? t('link.brutal', { target: sender.target_mbps }) : congestionLabels[sender.congestion];
}

export function adapterVersion(adapter: InstalledAdapter) {
  return adapter.builtin ? t('adapter.builtIn') : `${adapter.version} · ${adapter.digest.slice(0, 8)}`;
}

export function modeLabel(mode: components['schemas']['LinkMode'], parallel?: number | null) {
  if (mode === 'relay') return t('link.relayOnly');
  const label = mode === 'auto' ? t('common.auto') : t('link.only', { protocol: mode.toUpperCase() });
  return parallel && parallel > 1 ? t('link.portLimit', { mode: label, limit: parallel }) : label;
}

export function connectionPathLabel(path: components['schemas']['ConnectionPath'], active = 1) {
  const label = t(pathLabels[path]);
  return active > 1 ? t('link.activePorts', { path: label, active }) : label;
}

export function pathDecisionLabel(reason?: components['schemas']['PathDecisionReason'] | null) {
  return reason && reason !== 'direct' && reason !== 'relay' ? t(`monitor.${reason}`) : '';
}

export function interfaceLabel(exit?: Pick<LocalEgress, 'kind' | 'name'> | null, detailed = false) {
  if (!exit) return '';
  const kind = exit.kind !== 'unknown' ? t(`network.kind_${exit.kind}`) : '';
  const label = detailed && exit.name && kind && exit.name !== kind ? `${exit.name} · ${kind}` : kind || exit.name;
  return ['on_lan' in exit && exit.on_lan && t('network.onLan'), label].filter(Boolean).join(' · ');
}

export function egressFallback(exit?: LocalEgress | null) {
  switch (exit?.fallback_reason) {
    case 'no_physical_network': return t('network.noPhysical');
    case 'system_route': return t('network.systemRoute');
  }
}

export function serviceConnection(
  node: NodeView | undefined,
  direction: ServiceConnection['direction'],
  peerId: string,
  serviceId: string,
) {
  return node?.service_connections.find((connection) =>
    connection.direction === direction && connection.peer_id === peerId && connection.service_id === serviceId,
  );
}

// A session may keep its streams while it waits for a replacement path.
export function activeFlows(connection?: ServiceConnection) {
  return connection?.state === 'connected' ? connection.active_flows : 0;
}

export function serviceConnectionLabel(connection?: ServiceConnection, compact = false) {
  if (connection?.active_flows) {
    if (!activeFlows(connection)) return t('monitor.noSelection');
    return compact ? t('service.inUse') : t('link.active', { count: connection.active_flows });
  }
  if (connection?.state === 'connecting') {
    if (connection.link_mode === 'udp') return t('link.waitUdp');
    if (connection.link_mode === 'tcp') return t('link.waitTcp');
    if (connection.link_mode === 'relay') return t('link.waitRelay');
    return t('status.connecting');
  }
  if (connection?.state === 'connected') return t('link.idle');
  if (connection?.idle_released_at != null) return t('monitor.released');
  return t('link.disconnected');
}

function formatMetric(value: number, units: string[]) {
  let unit = 0;
  while (value >= 1000 && unit < units.length - 1) {
    value /= 1000;
    unit++;
  }
  return `${formats.metric(value)} ${units[unit]}`;
}

export function formatTraffic(bytes: number, perSecond = false) {
  return formatMetric(bytes, ['B', 'KB', 'MB', 'GB', 'TB']) + (perSecond ? '/s' : '');
}

export function formatLatency(ms: number) {
  return `${ms < 0.1 ? '<0.1' : formats.metric(ms)} ms`;
}

export function formatElapsed(ms: number) {
  return ms < 1000 ? formatLatency(ms) : formats.metric(ms / 1000) + ' s';
}

export function formatBandwidth(bitsPerSecond: number) {
  return formatMetric(bitsPerSecond, ['bps', 'kbps', 'Mbps', 'Gbps', 'Tbps']);
}

export function formatEndpoint(address: string | number, protocol: Protocol = 'tcp') {
  return `${protocol.toUpperCase()} ${address}`;
}

const accessStates: Record<Entry['access'], EntryPresentation<ParseKeys>> = {
  ready: { usable: true },
  stopped: { usable: false },
  service_disabled: { usable: false },
  provider_disabled: { usable: false },
  paused: { usable: false, issue: 'entry.paused', action: 'resume' },
  port_in_use: { usable: false, issue: 'entry.taken', action: 'port' },
  group_conflict: { usable: false, issue: 'entry.groupTaken', action: 'retry' },
  approval_required: { usable: false, issue: 'adapter.pending', action: 'review' },
  adapter_unsupported: { usable: false, issue: 'entry.unsupported' },
  blocked: { usable: false, issue: 'entry.blocked', action: 'retry' },
  pairing_required: { usable: false, issue: 'entry.unpaired', action: 'device' },
  revoked: { usable: false, issue: 'entry.revoked', action: 'remove' },
  needs_mapping: { usable: false, issue: 'catalog.waiting' },
  waiting_for_target: { usable: false, issue: 'entry.waiting' },
  reconnecting: { usable: false, issue: 'entry.reconnecting', action: 'device' },
  disconnected: { usable: false, issue: 'entry.offline', action: 'device' },
  udp_unavailable: { usable: false, issue: 'entry.udp', action: 'connect' },
  tcp_unavailable: { usable: false, issue: 'entry.tcp', action: 'connect' },
  relay_unavailable: { usable: false, issue: 'entry.relay', action: 'connect' },
  grant_required: { usable: false, issue: 'entry.denied', action: 'connect' },
  target_unavailable: { usable: true, issue: 'entry.failed' },
};

export function entryPresentation(entry: Pick<Entry, 'access'>, node?: Pick<NodeView, 'runtime'>): EntryPresentation {
  const state = node?.runtime === 'running' ? accessStates[entry.access] : accessStates.stopped;
  return state.issue ? { ...state, issue: t(state.issue) } : state;
}

export function disabledLabel(enabled?: boolean, providerEnabled?: boolean) {
  if (enabled === false) return t('service.disabled');
  return providerEnabled === false ? t('entry.providerDisabled') : '';
}

// Only explicit names add client-specific help. A port alone doesn't tell
// us what the application speaks.
export function entryClient(entry: Entry) {
  if (entry.protocol !== 'tcp' || entry.adapter_id || entry.web_url) return;
  const names = [entry.endpoint_name, entry.service_name];
  for (const name of names) {
    if (!name) continue;
    if (/^(open)?ssh$/i.test(name.trim())) return 'ssh';
    if (/(?:^|[ ._-])(?:smb|samba)$/i.test(name.trim())) return 'smb';
  }
}

export function entryAddress(entry: Entry) {
  if (entry.adapter_id === 'sunshine') return entry.listen_addr.replace(/:47989$/, '');
  return entry.web_url ?? entry.listen_addr;
}

export function entrySummary(entries: Entry[], node: NodeView | undefined, readyLabel: string) {
  if (node?.runtime !== 'running') return '';
  const states = entries.map((entry) => entryPresentation(entry, node));
  const ready = states.filter((state) => state.usable && !state.issue).length;
  if (!ready && states.every((state) => state.issue === states[0].issue)) return states[0].issue ?? t('status.starting');
  if (ready < entries.length) return t(entries[0].adapter_id ? 'entry.channelsReady' : 'entry.readyCount', { ready, total: entries.length });
  return readyLabel;
}
