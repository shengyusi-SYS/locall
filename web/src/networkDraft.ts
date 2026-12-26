import type { components } from './api/schema';
import type { Settings } from './api/types';

export const defaultDirectPort = 13132;

export const automaticTransport: components['schemas']['TransportSettings'] = {
  congestion: 'auto', stream_window_mib: 0, receive_window_mib: 0, send_window_mib: 0,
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

export function networkPatch(values: NetworkDraft, dirty: Dirty): components['schemas']['UpdateSettings'] {
  const { ip, port, candidate, mapping, directPort, transport, probeMode, probes } = values;
  const tcp: components['schemas']['UpdateTcp'] = {};
  if (dirty('mapping')) tcp.disable_port_mapping = !mapping;
  if (dirty('ip') || dirty('port')) {
    const host = ip.trim().replace(/^\[|\]$/g, '');
    tcp.bind = host ? `${host.includes(':') ? `[${host}]` : host}:${port || 0}` : null;
  }
  if (dirty('candidate') && ip.trim()) tcp.candidate = candidate.trim() || null;
  return {
    egress: dirty('egress') ? values.egress : undefined,
    lan_discovery: dirty('lan') ? values.lan : undefined,
    direct_port: dirty('directPort') ? Number(directPort) : undefined,
    infrastructure_mode: dirty('infrastructure') ? values.infrastructure : undefined,
    relay_urls: dirty('relays') ? lines(values.relays) : undefined,
    discovery_urls: dirty('discovery') ? lines(values.discovery) : undefined,
    proxy_url: dirty('proxy') ? values.proxy.trim() : undefined,
    address_probes: dirty('probeMode') || dirty('probes')
      ? probeMode === 'custom' ? { mode: probeMode, urls: lines(probes) } : { mode: probeMode }
      : undefined,
    tcp: Object.keys(tcp).length ? tcp : undefined,
    transport: dirty('transport') ? Object.fromEntries(Object.entries(transport)
      .filter(([key]) => dirty(`transport.${key as keyof typeof transport}`))) : undefined,
  };
}
