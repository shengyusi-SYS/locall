import { t } from './i18n';
import type { Device, NodeView, PeerConnection } from './api/types';

const controlStates = {
  connected: { label: 'link.connected', color: 'teal', priority: 3 },
  degraded: { label: 'monitor.degraded', color: 'orange', priority: 2 },
  connecting: { label: 'status.connecting', color: 'blue', priority: 1 },
  reconnecting: { label: 'link.reconnecting', color: 'blue', priority: 1 },
  released: { label: 'monitor.onDemand', color: 'gray', priority: 0 },
  disconnected: { label: 'link.disconnected', color: 'gray', priority: 0 },
} as const;

export function controlStatus(connection?: PeerConnection) {
  const state = connection?.state ?? 'disconnected';
  return controlStates[state === 'disconnected' && connection?.idle_released_at != null ? 'released' : state];
}

export function controlRequestError(code?: string | null) {
  return code === 'CONNECT_TIMEOUT' ? t('monitor.requestTimeout')
    : code === 'PEER_UNAVAILABLE' ? t('monitor.requestFailed') : code;
}

export function deviceNameError(value: string, optional = false): string | null {
  const name = value.trim();
  if (!name) return optional ? null : t('device.required');
  return Array.from(name).length > 64 ? t('device.length') : null;
}

export function deviceLabels<T extends Pick<Device, 'peer_id' | 'name'>>(devices: T[], connections?: NodeView['connections']) {
  const counts = new Map<string, number>();
  for (const device of devices) counts.set(device.name, (counts.get(device.name) ?? 0) + 1);
  const peers = new Map(connections?.map((item) => [item.peer_id, item]));
  return devices.map((device) => {
    const suffix = (counts.get(device.name) ?? 0) > 1 ? device.peer_id.slice(0, 6) : null;
    return {
      device, suffix, connection: peers.get(device.peer_id), value: device.peer_id,
      label: suffix ? `${device.name} · ${suffix}` : device.name,
    };
  });
}

export function deviceOptions(devices: Device[], connections?: NodeView['connections']) {
  const options = deviceLabels(devices, connections);
  if (!connections) return options;
  return options.sort((a, b) =>
    controlStatus(b.connection).priority - controlStatus(a.connection).priority
    || (b.connection?.last_seen_at ?? b.device.paired_at) - (a.connection?.last_seen_at ?? a.device.paired_at));
}
