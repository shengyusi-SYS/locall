import { t } from './i18n';
import { randomId } from '@mantine/hooks';
import type { components } from './api/schema';
import type { InstalledAdapter, Protocol, Service } from './api/types';
import { lastPathPart, sameSelector } from './programSelection';

type Endpoint = Service['endpoints'][number];

export function parseServiceInput(input: string) {
  const address = input.trim();
  const prefix = /^(tcp|udp):\/\//i.exec(address);
  const value = address.slice(prefix?.[0].length ?? 0);
  const web = /^https?:\/\//i.test(value);
  if (web && prefix) return null;
  const portOnly = /^\d+$/.test(value);
  if (!web && !portOnly && !/:\d+$/.test(value)) return null;
  try {
    const url = new URL(web ? value : `http://${portOnly ? `127.0.0.1:${value}` : value}`);
    const host = url.hostname === 'localhost' ? '127.0.0.1' : url.hostname;
    if (host !== '[::1]' && !/^127(?:\.\d{1,3}){3}$/.test(host)) return null;
    const port = Number(url.port || (url.protocol === 'https:' ? 443 : 80));
    if (!port || (!web && (url.pathname !== '/' || url.search || url.hash || url.username || url.password))) return null;
    const protocol: Protocol | undefined = web || prefix?.[1].toLowerCase() === 'tcp' ? 'tcp' : prefix ? 'udp' : undefined;
    const ipv6 = portOnly || url.hostname === 'localhost' ? `[::1]:${port}` : undefined;
    return { target: `${host}:${port}`, port, ipv6, web_url: web ? url.href : '', protocol };
  } catch { return null; }
}

export function endpointField(endpoint?: Endpoint) {
  return {
    key: endpoint?.id ?? randomId(),
    id: endpoint?.id,
    name: endpoint?.name ?? '',
    protocol: endpoint?.protocol,
    address: endpoint?.web_url || endpoint?.target || '',
  };
}

function savedLink(service?: Service) {
  return service?.endpoints.find((endpoint) => endpoint.web_url)?.web_url ?? '';
}

function sameEndpoints(saved: Endpoint[], inputs: components['schemas']['EndpointInput'][]) {
  return saved.length === inputs.length && saved.every((endpoint, index) => {
    const input = inputs[index];
    return endpoint.id === input.id && endpoint.target === input.target && endpoint.protocol === input.protocol
      && (endpoint.name ?? '') === (input.name ?? '') && (endpoint.web_url ?? '') === (input.web_url ?? '');
  });
}

export function serviceDraft(service?: Service) {
  return {
    kind: service?.kind ?? 'service',
    name: service?.name ?? '',
    endpoints: service?.endpoints.length && !service.program && !service.adapter ? service.endpoints.map(endpointField) : [endpointField()],
    executable: service?.program?.executable ?? '',
    directory: service?.program?.directory ?? '',
    arguments: service?.program?.arguments ?? [],
    programWebUrl: savedLink(service),
    linkMode: service?.link_mode ?? 'auto',
    parallel: service?.parallel ?? 1,
  };
}

export type ServiceDraft = ReturnType<typeof serviceDraft>;
export type ServiceTarget = ReturnType<typeof serviceTarget>;

export function serviceTarget(values: ServiceDraft, service?: Service,
  template?: { adapter: InstalledAdapter; port: number }, listening: Record<string, Protocol[]> = {}) {
  const { kind } = values;
  const program = {
    executable: values.executable.trim(),
    directory: values.directory.trim() || null,
    arguments: values.arguments,
  };
  const programChanged = service?.program && !sameSelector(service.program, program);
  const fields = kind === 'port' ? values.endpoints.slice(0, 1) : values.endpoints;
  const endpoints = fields.map(({ id, address, name, protocol: selected }) => {
    const parsed = parseServiceInput(address);
    const candidates = parsed ? [parsed.target, parsed.ipv6] : [];
    const find = (protocol: Protocol) => candidates.find((addr) => addr && listening[addr]?.includes(protocol));
    const tcp = find('tcp');
    const udp = find('udp');
    const detected = tcp && udp ? undefined : udp ? 'udp' : 'tcp';
    const protocol = parsed?.protocol ?? selected ?? detected;
    const matched = protocol === 'udp' ? udp : tcp;
    const saved = service?.endpoints.find((endpoint) => endpoint.id === id);
    // A web link can use localhost even if the saved listener uses IPv6.
    const previous = saved && parseServiceInput(saved.web_url || saved.target);
    return {
      id, protocol, name: kind === 'port' && !id ? undefined : name.trim() || undefined,
      target: saved && parsed && parsed.target === previous?.target ? saved.target : matched ?? parsed?.target ?? '',
      web_url: saved?.web_url && parsed?.web_url === previous?.web_url ? saved.web_url : parsed?.web_url ?? '',
    };
  });
  const webUrl = values.programWebUrl.trim();
  const programRuleChanged = programChanged || webUrl !== savedLink(service);
  const binding = template ? { digest: template.adapter.digest, base_port: template.port } : service?.adapter;
  const rule: components['schemas']['ServiceRule'] = binding ? {
    kind: 'service', adapter: binding, endpoints: [],
  } : kind === 'program' ? {
    kind, program, web_url: programRuleChanged ? webUrl : undefined,
  } : kind === 'service' ? { kind, endpoints } : { kind, endpoint: endpoints[0] };

  const showProtocol = endpoints.some((item) => item.protocol === 'udp');
  const ports = endpoints.filter((item) => item.target).map(({ protocol, target }) =>
    `${showProtocol && protocol ? protocol.toUpperCase() + ' ' : ''}${target.split(':').at(-1)}`);
  const defaultName = template ? template.adapter.name : kind === 'program' ? lastPathPart(program.directory) || lastPathPart(program.executable)
    : ports.length > 3 ? t('draft.ports', { first: ports[0], total: ports.length }) : ports.length ? (showProtocol ? ports.join(t('common.separator')) : t('common.port', { port: ports.join(t('common.separator')) })) : undefined;
  const update: components['schemas']['UpdateService'] = {};
  if (service) {
    const name = values.name.trim();
    if (name && name !== service.name) update.name = name;
    if (values.linkMode !== service.link_mode) update.link_mode = values.linkMode;
    if (values.linkMode !== 'relay' && values.parallel !== service.parallel) update.parallel = values.parallel;
    const changed = binding ? binding.digest !== service.adapter?.digest || binding.base_port !== service.adapter?.base_port
      : kind === 'program' ? programRuleChanged : !sameEndpoints(service.endpoints, endpoints);
    if (changed) {
      update.rule = rule;
      update.expected_rule_revision = service.rule_revision;
    }
  }
  return { rule, program, defaultName, update, endpoints };
}
