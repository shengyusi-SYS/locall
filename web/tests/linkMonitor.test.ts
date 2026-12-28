import { beforeAll, expect, test } from 'bun:test';
import type { Entry, LinkHistory, LinkSample, ServiceConnection } from '../src/api/types';
import { setLanguage } from '../src/i18n';
import { eventText, historyWindow } from '../src/linkHistory';
import { canMeasure, discoveryState, monitorUrl, pathChoices, preferredService, preferLinkEntry, serviceLinks, tcpTimings, workspaceMonitorUrl } from '../src/linkMonitor';
import { serviceConnectionLabel } from '../src/servicePresentation';

beforeAll(() => setLanguage('zh-CN'));

const found = {
  sources: [], enabled: true, failures: 0, missing: 0, records: 1, has_direct_hints: false, timed_out: false, relay_hosts: ['relay.example.org'],
};
const missing = { ...found, records: 0, missing: 1, relay_hosts: [] };

test('remote discovery keeps partial records and missing results distinct', () => {
  expect(discoveryState(missing)).toBe('missing');
  expect(discoveryState({ ...missing, enabled: false })).toBe('disabled');
  expect(discoveryState({ ...missing, records: 1 })).toBe('empty');
  expect(discoveryState({ ...found, timed_out: true, failures: 1 })).toBe('found');
  expect(discoveryState({ ...missing, timed_out: true })).toBe('timedOut');
  expect(discoveryState({ ...missing, has_direct_hints: true })).toBe('found');
});

function observed(at: number, rtt_ms: number, sent_packets = 100, lost_packets = 1): LinkSample {
  return { at, route: { path: 'direct', rtt_ms }, sent_packets, lost_packets };
}

test('a carrier or an open path is distinct from the path selected under the service policy', () => {
  const service = { id: 'web', direction: 'outgoing', name: 'Web', mode: 'tcp' } as const;
  const history = { now: 1, samples: [], tcp_carrier: 'ready' as const, open_paths: [
    { id: '0', selectable: false, selected: false, sent_packets: 1, lost_packets: 0, route: { path: 'direct' as const, rtt_ms: 4 } },
  ] };
  const tcp = pathChoices(history, service);
  expect(tcp.choices.map((c) => c.state)).toEqual(['excluded', 'notOpen', 'excluded']);
  expect(tcp.carrier).toBe('ready');
  const relay = pathChoices(history, { ...service, mode: 'relay' });
  expect(relay.choices.map((c) => c.state)).toEqual(['excluded', 'excluded', 'notOpen']);
  expect(relay.carrier).toBeUndefined();
  const control = pathChoices(history);
  expect(control.choices.map((c) => c.state)).toEqual(['available', 'servicesOnly', 'notOpen']);
  expect(control.primary).toBeUndefined();

  history.open_paths[0].selected = true;
  history.open_paths[0].selectable = true;
  const routing: NonNullable<LinkHistory['routing']> = { session: 's', mode: 'auto', parallel: 1, ports: [], fallback: false,
    preference: { strategy: 'latency' }, decision_reason: 'trial' };
  const trial = pathChoices({ ...history, routing }, service);
  expect(trial.carrier).toBe('only');
  const member = { ...history.open_paths[0], selectable: false, route: { path: 'tcp' as const, rtt_ms: 4 } };
  const remaining = pathChoices({ ...history, routing, open_paths: [member] }, service);
  expect(remaining.carrier).toBe('ready');
  expect(remaining.current?.selectable).toBe(false);
  expect(trial.choices[0].state).toBe('selected');
  expect(trial.primary).toEqual({ action: 'select', path_id: '0' });
  const udp = pathChoices({ ...history, routing: { ...routing, mode: 'udp',
    preference: { ...routing.preference, temporary: '0' } } }, service);
  expect(udp.choices.filter(({ kind }) => udp.allows(kind)).map(({ kind }) => kind)).toEqual(['direct']);
  expect(udp.primary).toEqual({ action: 'auto' });
});

test('TCP timing keeps measured phases including a zero sync time', () => {
  const timings = tcpTimings({ exchange_ms: 12, sync_ms: 0, connect_ms: 31, handshake_ms: 21, validate_ms: null });
  expect(timings.map(({ label }) => label)).toEqual(['tcpExchange', 'tcpSync', 'tcpConnect', 'tcpHandshake']);
  expect(timings[1].ms).toBe(0);
});

test('packet loss uses weighted contiguous deltas, excluding time outside the selected range and path changes', () => {
  const history = historyWindow({ now: 90_000, samples: [
    observed(29_000, 999), observed(30_000, 10, 100, 10), observed(35_000, 20, 10, 1), observed(40_000, 30, 990, 9),
    { ...observed(45_000, 40), change: 'path', route: { path: 'relay', relay_host: 'a', rtt_ms: 40 } },
    { ...observed(50_000, 50), change: 'path', route: { path: 'relay', relay_host: 'b', rtt_ms: 50 } },
    observed(85_000, 60), { at: 90_000, change: 'path', ended: 'idle' },
  ] }, 1);
  expect(history.median).toBe(35);
  expect(history.p95).toBe(60);
  expect(history.loss).toBe(1);
  expect(history.sent).toBe(1000);
  expect(history.points.filter((point) => point.rtt === null)).toHaveLength(5);
  expect(eventText(history.events[0])).toContain('空闲已释放，按需重连');
  expect(history.events[1].previous).toBeUndefined();
  expect(history.events[2].previous?.route?.relay_host).toBe('a');
});

test('history distinguishes real-time traffic from both rollback reasons', () => {
  const label = (decision_reason: LinkSample['decision_reason']) =>
    eventText({ sample: { ...observed(2000, 20), decision_reason } });
  expect(label('realtime')).toContain('实时通道接入，已停止比较');
  expect(label('inconclusive')).toContain('未能完成比较');
  expect(label('restored')).toContain('提速不明显');
});

test('control timeout, same-kind path replacement, fallback and connection loss stay distinct', () => {
  const history = historyWindow({ now: 30_000, samples: [
    { ...observed(0, 28), path_id: '0' },
    { ...observed(5_000, 30), path_id: '0', change: 'status', error_code: 'CONNECT_TIMEOUT' },
    { ...observed(10_000, 28), path_id: '1', change: 'path' },
    { at: 15_000, change: 'path', path_id: '2', route: { path: 'relay', rtt_ms: 500 }, ended: 'path_timeout', decision_reason: 'fallback', receive_gap_ms: 4200 },
    { at: 20_000, change: 'path', relay_duration_ms: 5000 }, { at: 25_000, change: 'path', ended: 'peer_closed' },
  ] }, 1);
  expect(history.sent).toBe(100);
  expect(history.events.map(eventText)).toEqual([
    '对端关闭连接', '经中继 #2 → 暂未选路 · 中继时长 5 s',
    'UDP 直连 #1 · 路径超时 → 经中继 #2 · 临时回退 · 接收间隔 4.2 s',
    'UDP 直连 #0 → UDP 直连 #1 · 已恢复', 'UDP 直连 #0 · 控制请求超时',
  ]);
});

test('no activity does not claim zero latency, zero loss or hide a failure', () => {
  const last = { at: 100, error_code: 'PEER_UNAVAILABLE' };
  const history = historyWindow({ now: 500, samples: [last] }, 15);
  expect(history.median).toBeNull();
  expect(history.loss).toBeNull();
  expect(history.events[0].sample.error_code).toBe('PEER_UNAVAILABLE');
  expect(historyWindow({ now: 500, samples: [observed(200, 15, 0, 0)] }, 1).loss).toBeNull();
  expect(historyWindow({ now: 5000, samples: [observed(0, 15), observed(5000, 15, 2, 4)] }, 1).loss).toBeNull();
});

test('monitor starts with the busiest active service within the selected device scope', () => {
  const a: ServiceConnection = { active_flows: 1, peer_id: 'a', service_id: 'web', direction: 'incoming',
    state: 'connected', traffic: { sent_bytes: 0, received_bytes: 0 } };
  const b = { ...a, peer_id: 'b', active_flows: 4 };
  const monitor = (query: string) => workspaceMonitorUrl(new URLSearchParams(query), [a, b]);
  expect(monitor('service=web&recipient=a')).toBe(monitorUrl('a', a));
  expect(monitor('service=web')).toBe(monitorUrl('b', b));
  expect(monitor('received=a/web')).toBe('/links?peer=a&direction=outgoing&service=web');
  expect(preferredService([a, b])).toBe(b);
  expect(preferredService([a, b], 'a')).toBe(a);
  expect(preferredService([{ ...a, active_flows: 0 }])).toBeUndefined();
});

test('grouped entries use an enabled port, distinguish directions and do not merge devices', () => {
  const entry: Entry = { access: 'ready', id: 'one', enabled: true, status: 'listening', endpoint_id: 'a', listen_addr: '127.0.0.1:80',
    service_id: 'web', peer_id: 'mac', protocol: 'tcp', primary: false, discovered: true };
  const connection: ServiceConnection = { active_flows: 0, peer_id: 'mac', service_id: 'web', direction: 'incoming',
    state: 'disconnected', idle_released_at: 20, traffic: { sent_bytes: 0, received_bytes: 0 } };
  const links = serviceLinks('mac', [entry, { ...entry, id: 'two', enabled: false, primary: true },
    { ...entry, id: 'other', peer_id: 'windows' }], [], [connection]);
  expect(links).toHaveLength(2);
  expect(links[0].entry?.id).toBe('one');
  expect(links[1].direction).toBe('incoming');
  const blocked: Entry = { ...entry, status: 'blocked', access: 'port_in_use' };
  const revoked: Entry = { ...entry, id: 'revoked', primary: true, access: 'revoked' };
  expect(canMeasure(blocked)).toBe(true);
  expect(canMeasure({ ...entry, service_enabled: false, access: 'service_disabled' })).toBe(false);
  expect(canMeasure({ ...entry, provider_enabled: false, access: 'provider_disabled' })).toBe(false);
  expect(canMeasure(revoked)).toBe(false);
  expect([revoked, blocked].reduce(preferLinkEntry)).toBe(blocked);
  expect(serviceLinks('mac', [blocked, revoked], [], [])[0].entry).toBe(blocked);
  expect(serviceConnectionLabel(connection)).toBe('空闲已释放，按需重连');
  expect(monitorUrl('mac', connection)).toBe('/links?peer=mac&direction=incoming&service=web');
});
