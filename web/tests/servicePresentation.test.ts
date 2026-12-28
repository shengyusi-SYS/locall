import { setLanguage } from '../src/i18n';
import { beforeAll, expect, test } from 'bun:test';
import { entryAddress, entryClient, entryPresentation } from '../src/servicePresentation';
import { controlStatus } from '../src/deviceNames';
import { serviceCatalog, serviceUrl } from '../src/serviceCatalog';
import type { Entry, NodeView } from '../src/api/types';

beforeAll(() => setLanguage('zh-CN'));

const node: NodeView = { device_id: 'local', name: 'local', version: '1.0.0', runtime: 'running', active_flows: 0, program_rules: true,
  network_pending: [], service_connections: [] };
const entry: Entry = { access: 'ready', id: 'entry', peer_id: 'peer', service_id: 'service', endpoint_id: 'endpoint',
  protocol: 'tcp', primary: true, discovered: false, listen_addr: '127.0.0.1:41001', enabled: true, status: 'listening', last_error: null };

test('the recovery action matches the affected side, with one start action when stopped', () => {
  expect(entryPresentation({ ...entry, access: 'port_in_use' }, node).action).toBe('port');
  expect(entryPresentation({ ...entry, access: 'target_unavailable' }, node).usable).toBe(true);
  expect(entryPresentation(entry, { ...node, runtime: 'stopped' })).toEqual({ usable: false });
});

test('a delayed directory request leaves an active service in use', () => {
  const live: NodeView = { ...node, connections: [{ peer_id: 'peer', state: 'degraded', directory_ready: false }],
    service_connections: [{ peer_id: 'peer', service_id: 'service', direction: 'outgoing', state: 'connected',
      active_flows: 1, traffic: { sent_bytes: 10, received_bytes: 12 } }] };
  const service = () => serviceCatalog({ entries: [entry], remote: [], devices: [], services: [], node: live, search: '' }).received[0];
  expect(controlStatus(live.connections?.[0]).label).toBe('monitor.degraded');
  expect(service().summary).toMatchObject({ status: '使用中', active: true });
  expect(service().peerUnavailable).toBe(false);
  live.service_connections[0].state = 'connecting';
  expect(service().summary).toMatchObject({ status: '暂未选路', active: false });
});

test('a multi-port service reports partial access independently for each peer', () => {
  const waiting: Entry = { ...entry, endpoint_id: 'other', access: 'waiting_for_target' };
  const data = {
    entries: [{ ...entry, web_url: 'http://localhost:41001' }, waiting, { ...entry, peer_id: 'second' }],
    remote: [{ id: 'service', peer_id: 'peer', name: '相册', target_generation: 1, link_mode: 'auto' as const, parallel: 1 as const, available: true,
      endpoints: [{ id: 'endpoint', state: 'ready' as const, port: 80 }, { id: 'new', state: 'ready' as const, port: 3900 }] }],
    devices: [], services: [], node, search: '',
  };
  const { received } = serviceCatalog(data);
  expect(received.map((item) => item.summary.status)).toEqual(['1/2 个入口就绪', '']);
  expect(received[0].primary?.id).toBe(entry.id);
  expect(received[0].missing.map((ep) => ep.id)).toEqual(['new']);
  expect(serviceCatalog({ ...data, search: '3900' }).received.map((item) => item.summary.name)).toEqual(['相册']);
  expect(serviceCatalog({ ...data, peer: 'second' }).received.map((item) => item.peerId)).toEqual(['second']);
});

test('service navigation survives joining or replacing a port and keeps the right peer', () => {
  const service = new URL(serviceUrl(entry.peer_id, entry.service_id, 'outgoing'), 'http://test');
  const { catalog, received } = serviceCatalog({ remote: [], services: [], devices: [], node, search: 'absent',
    entries: [{ ...entry, id: 'replaced', listen_addr: '127.0.0.1:8001' }, { ...entry, peer_id: 'other' }] });
  expect(received).toHaveLength(0);
  expect(catalog.filter((item) => item.key === service.searchParams.get('received')).map((item) => item.summary.address)).toEqual(['127.0.0.1:8001']);
  expect(entryClient({ ...entry, service_name: 'ws-smb' })).toBe('smb');
  expect(entryClient({ ...entry, endpoint_name: 'SSH' })).toBe('ssh');
  expect(entryAddress({ ...entry, adapter_id: 'sunshine', listen_addr: '127.0.0.1:47989' })).toBe('127.0.0.1');
  expect(entryAddress({ ...entry, adapter_id: 'sunshine' })).toBe('127.0.0.1:41001');
});

test('a disabled service keeps its address and identifies who disabled it without a repair action', () => {
  const entries: Entry[] = [
    { ...entry, access: 'service_disabled', service_enabled: false },
    { ...entry, service_id: 'second', access: 'provider_disabled', provider_enabled: false },
  ];
  const { received } = serviceCatalog({ entries, remote: [], devices: [], services: [], node, search: '' });
  expect(received.map((item) => item.summary.status)).toEqual(['已停用', '提供方已停用']);
  for (const item of received) {
    expect(item.summary).toMatchObject({ address: entry.listen_addr, issue: false, active: false });
    expect(entryPresentation(item.primary!, node)).toEqual({ usable: false });
  }
});

test('application channels share a primary address and recover as a group', () => {
  const primary = { ...entry, adapter_id: 'demo' };
  const media: Entry = { ...primary, id: 'media', endpoint_id: 'media', primary: false, protocol: 'udp' };
  const { received } = serviceCatalog({ entries: [media, primary], remote: [], devices: [], services: [], node, search: 'udp' });
  expect(received).toHaveLength(1);
  expect(received[0].primary).toBe(primary);
  expect(received[0].summary.description).toContain('2 个通道');
  expect(entryPresentation({ access: 'group_conflict' }, node).action).toBe('retry');
});

test('a saved group without its current primary keeps actions but offers no address', () => {
  const paused: Entry = { ...entry, primary: false, adapter_id: 'demo', access: 'paused', enabled: false };
  const media: Entry = { ...paused, id: 'media', endpoint_id: 'media', listen_addr: '127.0.0.1:41002', protocol: 'udp' };
  for (const entries of [[paused, media], [media, paused]]) {
    const [item] = serviceCatalog({ entries, remote: [], devices: [], services: [], node, search: '' }).received;
    expect(item.primary).toBeUndefined();
    expect(item.summary.address).toBeUndefined();
    expect(entryPresentation(item.actionEntry!, node).action).toBe('resume');
  }
});

test('only a client script awaiting local approval prompts for review', () => {
  const service = { id: 'service', peer_id: 'peer', name: '游戏', target_generation: 1, link_mode: 'auto' as const, parallel: 1 as const, available: true,
    endpoints: [{ id: 'media', protocol: 'udp' as const, state: 'ready' as const, port: 8888 }] };
  const adapter = { id: 'demo', digest: 'package', client_digest: 'script' };
  const remote = [service, { ...service, id: 'b', adapter }, { ...service, id: 'c', adapter: { ...adapter, approved: true } }];
  const { received } = serviceCatalog({ entries: [], remote, devices: [], services: [], node, search: '' });
  expect(received.map((item) => item.needsApproval)).toEqual([false, true, false]);
});
