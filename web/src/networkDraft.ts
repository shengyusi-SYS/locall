import type { components } from './api/schema';
import type { Egress, Settings } from './api/types';

export const defaultDirectPort = 13132;

export const canMapPort = (policy: Egress) => policy.mode === 'system' ||
  (policy.mode === 'prefer_physical' && (!policy.cellular || policy.cellular === 'auto'));

export const automaticTransport: components['schemas']['TransportSettings'] = {
  congestion: 'auto', tcp_congestion: 'auto', relay_congestion: 'auto',
  stream_window_mib: 0, receive_window_mib: 0, send_window_mib: 0,
  upload_mbps: 0, download_mbps: 0, loss_compensation: true,
};

export function networkValues(settings: Settings) {
  const bind = settings.tcp?.bind ?? '';
  const colon = bind.lastIndexOf(':');
  return {
    lan: settings.lan_discovery ?? true,
    egress: settings.egress ?? { mode: 'system' as const },
    directPort: (settings.direct_port ?? 0) as number | string,
    infrastructure: settings.infrastructure_mode,
    relays: settings.relay_urls.join('\n'),
    discovery: settings.discovery_urls.join('\n'),
    proxy: settings.proxy_url ?? '',
    probeMode: settings.address_probes?.mode ?? 'auto',
    probes: settings.address_probes?.mode === 'custom' ? settings.address_probes.urls.join('\n') : '',
    ip: bind.slice(0, colon).replace(/^\[|\]$/g, ''),
    port: (Number(bind.slice(colon + 1)) || '') as number | string,
    candidate: settings.tcp?.candidate ?? '',
    mapping: !settings.tcp?.disable_port_mapping,
    transport: settings.transport ?? automaticTransport,
  };
}

const lines = (text: string) => text.split('\n').map((item) => item.trim()).filter(Boolean);

type NetworkDraft = ReturnType<typeof networkValues>;
type Dirty = (field: keyof NetworkDraft | `transport.${keyof NetworkDraft['transport']}`) => boolean;

function edited<T extends object>(values: T, dirty: (key: keyof T) => boolean): Partial<T> {
  const changes: Partial<T> = {};
  for (const key of Object.keys(values) as (keyof T)[]) {
    if (dirty(key)) changes[key] = values[key];
  }
  return changes;
}

// Keep raw form values until submission, including an empty or incomplete port.
export function networkEdits({ transport, ...fields }: NetworkDraft, dirty: Dirty) {
  return {
    ...edited(fields, dirty),
    transport: edited(transport, (key) => dirty(`transport.${key}`)),
  };
}

export function restoreNetworkEdits(saved: NetworkDraft, edits: ReturnType<typeof networkEdits>): NetworkDraft {
  return { ...saved, ...edits, transport: { ...saved.transport, ...edits.transport } };
}

export function networkPatch(values: NetworkDraft, dirty: Dirty): components['schemas']['UpdateSettings'] {
  const changes = networkEdits(values, dirty);
  const { ip, port, probeMode, probes } = values;
  const tcp: components['schemas']['UpdateTcp'] = {};
  if (changes.mapping !== undefined) tcp.disable_port_mapping = !changes.mapping;
  if (changes.ip !== undefined || changes.port !== undefined) {
    const host = ip.trim().replace(/^\[|\]$/g, '');
    tcp.bind = host ? `${host.includes(':') ? `[${host}]` : host}:${port || 0}` : null;
  }
  if (changes.candidate !== undefined && ip.trim()) tcp.candidate = changes.candidate.trim() || null;
  return {
    egress: changes.egress,
    lan_discovery: changes.lan,
    direct_port: changes.directPort !== undefined ? Number(changes.directPort) : undefined,
    infrastructure_mode: changes.infrastructure,
    relay_urls: changes.relays !== undefined ? lines(changes.relays) : undefined,
    discovery_urls: changes.discovery !== undefined ? lines(changes.discovery) : undefined,
    proxy_url: changes.proxy?.trim(),
    address_probes: changes.probeMode !== undefined || changes.probes !== undefined
      ? probeMode === 'custom' ? { mode: probeMode, urls: lines(probes) } : { mode: probeMode }
      : undefined,
    tcp: Object.keys(tcp).length ? tcp : undefined,
    transport: Object.keys(changes.transport).length ? changes.transport : undefined,
  };
}
