import { beforeAll, expect, test } from 'bun:test';
import type { Entry, LinkCheck, LinkHistory, LinkReport, LinkSample, ServiceConnection } from '../src/api/types';
import { setLanguage } from '../src/i18n';
import { eventText, historyWindow } from '../src/linkHistory';
import { canMeasure, diagnosis, discoveryState, monitorUrl, pathChoices, preferredService, preferLinkEntry, serviceLinks, tcpDetails, workspaceMonitorUrl } from '../src/linkMonitor';
import { serviceConnectionLabel } from '../src/servicePresentation';

beforeAll(() => setLanguage('zh-CN'));

const relay = { host: 'relay.example.org', health: 'connected' as const };
const report: LinkReport = {
  lan: { status: 'active' }, udp_listen_addresses: [], tcp_listen_addresses: [],
  now: 123, stations: [], started_at: 1, relays: [relay], relay_changes: [], discovery_hosts: ['discovery.example.org'], infrastructure_mode: 'hybrid',
  mapped_v4: true, mapped_v6: false, probes_enabled: true,
};
const found = {
  sources: [], enabled: true, failures: 0, missing: 0, records: 1, has_direct_hints: false, timed_out: false, relay_hosts: [relay.host],
};
const missing = { ...found, records: 0, missing: 1, relay_hosts: [] };
const check: LinkCheck = { at: 123, directory_ms: 10_010, local: found, remote: missing, proxy: 'disabled',
  fixed_addresses: [], lan_addresses: [], history_addresses: [],
  directory_error: { code: 'CONNECT_TIMEOUT', message: 'Device connection timed out' } };

test('discovery distinguishes missing, unusable, disabled and partial results from directory availability', () => {
  expect(discoveryState(missing)).toBe('missing');
  expect(discoveryState({ ...missing, enabled: false })).toBe('disabled');
  expect(discoveryState({ ...missing, records: 1 })).toBe('empty');
  expect(discoveryState({ ...found, timed_out: true, failures: 1 })).toBe('found');
  expect(discoveryState({ ...missing, timed_out: true })).toBe('timedOut');
  expect(discoveryState({ ...missing, has_direct_hints: true })).toBe('found');
  expect(diagnosis(check, report)).toBe('remoteMissing');
  expect(diagnosis({ ...check, proxy: 'refused' }, report)).toBe('proxyProblem');
  expect(diagnosis(check, { ...report, relays: [{ ...relay, health: 'denied' }] })).toBe('homeProblem');
  expect(diagnosis({ ...check, remote: found }, report)).toBe('dialProblem');
  expect(diagnosis({ ...check, directory_error: null }, report)).toBe('directoryPartial');
  expect(diagnosis({ ...check, remote: found, directory_error: null }, report)).toBe('directoryOk');
  expect(diagnosis({ ...check, directory_error: null, fixed_addresses: [
    { address: 'nas.example.org', resolved: [], state: 'identity_mismatch' },
  ] }, report)).toBe('fixedMismatch');
});

function observed(at: number, rtt_ms: number, sent_packets = 100, lost_packets = 1): LinkSample {
  return { at, route: { path: 'direct', rtt_ms }, sent_packets, lost_packets };
}

test('a carrier or an open path is distinct from the path selected under the service policy', () => {
  const service = { id: 'web', direction: 'outgoing', name: 'Web', mode: 'tcp' } as const;
  const history = { now: 1, samples: [], tcp_carrier: 'ready' as const, open_paths: [
    { id: '0', selectable: false, selected: false, sent_packets: 1, lost_packets: 0, route: { path: 'direct' as const, rtt_ms: 4 } },
  ] };
  expect(pathChoices(history, service).map((c) => c.state)).toEqual(['excluded', 'notOpen', 'excluded']);
  expect(pathChoices(history, { ...service, mode: 'relay' }).map((c) => c.state)).toEqual(['excluded', 'excluded', 'notOpen']);
  expect(pathChoices(history).map((c) => c.state)).toEqual(['available', 'servicesOnly', 'notOpen']);
  history.open_paths[0].selected = true;
  expect(pathChoices(history, { ...service, mode: 'auto' })[0].state).toBe('selected');
});

test('TCP timing keeps measured phases and only marks the other family unused once the carrier is ready', () => {
  const attempt: NonNullable<LinkHistory['tcp_attempt']> = {
    at: 1, source: 'negotiated', stage: 'connected', ip_version: 6,
    timings: { exchange_ms: 12, sync_ms: 0, connect_ms: 31, validate_ms: null },
    families: [{ ip_version: 4, stage: 'dial', elapsed_ms: 29 }, { ip_version: 6, stage: 'connected', elapsed_ms: 31 }],
  };
  const race = tcpDetails(attempt, 'connecting');
  expect(race.timings.map(({ label }) => label)).toEqual(['tcpExchange', 'tcpSync', 'tcpConnect']);
  expect(race.families[0].superseded).toBe(false);
  attempt.stage = 'validated';
  expect(tcpDetails(attempt, 'ready').families.map((f) => f.superseded)).toEqual([true, false]);
  attempt.families[0].error = { code: 'TCP_DIAL_FAILED', message: 'TCP dial failed' };
  expect(tcpDetails(attempt, 'ready').families[0].superseded).toBe(false);
});

test('packet loss uses weighted contiguous deltas, excluding time outside the selected range and path changes', () => {
  const history = historyWindow({ now: 90_000, samples: [
    observed(29_000, 999), observed(30_000, 10, 100, 10), observed(35_000, 20, 10, 1), observed(40_000, 30, 990, 9),
    { ...observed(45_000, 40), route: { path: 'relay', relay_host: 'a', rtt_ms: 40 } },
    { ...observed(50_000, 50), route: { path: 'relay', relay_host: 'b', rtt_ms: 50 } },
    observed(85_000, 60), { at: 90_000, ended: 'idle' },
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

test('control timeout, same-kind path replacement, fallback and connection loss stay distinct', () => {
  const history = historyWindow({ now: 30_000, samples: [
    { ...observed(0, 28), path_id: '0' },
    { ...observed(5_000, 30), path_id: '0', error_code: 'CONNECT_TIMEOUT' },
    { ...observed(10_000, 28), path_id: '1' },
    { at: 15_000, path_id: '2', route: { path: 'relay', rtt_ms: 500 }, ended: 'path_timeout', decision_reason: 'fallback' },
    { at: 20_000 }, { at: 25_000, ended: 'peer_closed' },
  ] }, 1);
  expect(history.sent).toBe(100);
  expect(history.events.map(eventText)).toEqual([
    '对端关闭连接', '经中继 #2 → 暂未选路',
    'UDP 直连 #1 · 路径超时 → 经中继 #2 · 临时回退',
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
  expect(canMeasure(revoked)).toBe(false);
  expect([revoked, blocked].reduce(preferLinkEntry)).toBe(blocked);
  expect(serviceLinks('mac', [blocked, revoked], [], [])[0].entry).toBe(blocked);
  expect(serviceConnectionLabel(connection)).toBe('空闲已释放，按需重连');
  expect(monitorUrl('mac', connection)).toBe('/links?peer=mac&direction=incoming&service=web');
});
