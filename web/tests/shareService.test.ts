import { afterEach, beforeEach, expect, test } from 'bun:test';
import { QueryClient } from '@tanstack/react-query';
import type { components } from '../src/api/schema';
import type { Service } from '../src/api/types';

const originalWindow = Object.getOwnPropertyDescriptor(globalThis, 'window');
const a = { value: 'peer-a', label: 'A', device: { pairing_id: 'pair-a', guest: false } };
const b = { value: 'peer-b', label: 'B', device: { pairing_id: 'pair-b', guest: false } };
const draft = { name: 'Web', rule: { kind: 'port' as const, endpoint: { target: '127.0.0.1:8080' } } };
const saved: Service = {
  id: 'service', name: draft.name, kind: draft.rule.kind, link_mode: 'auto', parallel: 1, target_generation: 1, rule_revision: 1,
  endpoints: [{ ...draft.rule.endpoint, id: 'web', state: 'ready' }],
};
const requests: string[] = [];
const bodies: unknown[] = [];
const client = new QueryClient();
let failed: string;
let generation = 1;
let pairingB: string;
let access: components['schemas']['UsedServiceView'] | 'approval';

beforeEach(() => {
  failed = '';
  generation = 1;
  pairingB = b.device.pairing_id;
  access = { peer_id: a.value, service_id: saved.id, entries: [], conflicts: [] };
  requests.length = 0;
  bodies.length = 0;
  Object.defineProperty(globalThis, 'window', { configurable: true, value: {
    location: { origin: 'https://localhost' },
    fetch: async (request: Request) => {
      const path = new URL(request.url).pathname;
      requests.push(`${request.method} ${path}`);
      const body = request.body && await request.json();
      if (body) bodies.push(body);
      if (request.method === 'PUT' || path === '/api/v1/share-links') {
        const pairing = path.endsWith(b.value) ? pairingB : a.device.pairing_id;
        if (body.target_generation !== generation || (request.method === 'PUT' && body.pairing_id !== pairing)) {
          return Response.json({ code: 'GRANT_STALE', message: 'stale' }, { status: 409 });
        }
      }
      if (failed && path.endsWith(failed)) {
        return Response.json({ code: 'PEER_UNAVAILABLE', message: 'test' }, { status: 503 });
      }
      if (path === '/api/v1/services') return Response.json(saved);
      if (path === '/api/v1/share-links') return Response.json({ text: 'link' });
      if (path === '/api/v1/entries' || path === '/api/v1/share-links/claim' || path === '/api/v1/entries/paused') {
        return access === 'approval'
          ? Response.json({ code: 'ADAPTER_APPROVAL_REQUIRED', message: 'approve' }, { status: 409 })
          : Response.json(request.method === 'PATCH' ? { id: 'paused', adapter_id: 'app' } : access);
      }
      return Response.json({ runtime: 'running' });
    },
  } });
});

afterEach(() => {
  client.clear();
  if (originalWindow) Object.defineProperty(globalThis, 'window', originalWindow);
  else Reflect.deleteProperty(globalThis, 'window');
});

test('creating without recipients needs neither runtime nor grants', async () => {
  const { createService } = await import('../src/shareService');
  const poll = Promise.withResolvers<never[]>();
  const previous = client.prefetchQuery({ queryKey: ['services'], queryFn: () => poll.promise });
  expect(await createService(client, draft)).toEqual(saved);
  poll.resolve([]);
  await previous;
  expect(client.getQueryData(['services'])).toEqual([{ ...saved, shared_with: [] }]);
  expect(requests).toEqual(['POST /api/v1/services']);
});

test('retry after a partial failure reuses the created service and successful grants', async () => {
  const { createService, pendingSharesQuery, shareService } = await import('../src/shareService');
  failed = b.value;
  const result = await shareService(client, await createService(client, draft), [a, b]);
  expect(result.service).toEqual(saved);
  expect(result.failed.map((item) => item.recipient)).toEqual([b]);
  const { queryKey } = pendingSharesQuery();
  expect(client.getQueryData(queryKey)).toEqual([
    { serviceId: saved.id, generation: 1, peerId: b.value, pairingId: b.device.pairing_id },
  ]);
  failed = '';
  expect(await shareService(client, result.service, result.failed.map(({ recipient }) => recipient))).toEqual({ service: saved, failed: [] });
  expect(client.getQueryData(queryKey)).toEqual([]);
  expect(requests).toEqual([
    'POST /api/v1/services',
    'POST /api/v1/runtime/start',
    'PUT /api/v1/services/service/grants/peer-a',
    'PUT /api/v1/services/service/grants/peer-b',
    'PUT /api/v1/services/service/grants/peer-b',
  ]);
});

test('resuming a share keeps only the failed devices still paired and not already granted', async () => {
  const { pendingSharesQuery, shareService, unfinishedShares } = await import('../src/shareService');
  client.setQueryData(['node'], { runtime: 'running', device_id: 'local' });
  failed = b.value;
  await shareService(client, saved, [a, b]);
  const { queryKey } = pendingSharesQuery('local');
  const pending = client.getQueryData(queryKey)!;
  const updated = { ...saved, target_generation: 2, shared_with: [] };
  expect(client.getQueryData(pendingSharesQuery('other').queryKey)).toBeUndefined();
  expect(unfinishedShares(pending, updated, [a, b], a.value)).toEqual([]);
  expect(unfinishedShares(pending, updated, [a, b], b.value)).toEqual([
    { serviceId: saved.id, generation: 1, peerId: b.value, pairingId: b.device.pairing_id },
  ]);
  expect(unfinishedShares(pending, updated, [{ ...b, device: { ...b.device, pairing_id: 'new-pair' } }])).toEqual([]);
  expect(unfinishedShares(pending, { ...updated, shared_with: [{ peer_id: b.value, name: b.label }] }, [a, b])).toEqual([]);
  failed = '';
  generation = 2;
  await shareService(client, updated, [b]);
  expect(client.getQueryData(queryKey)).toEqual([]);
});

test('a retry cannot silently authorize a different target', async () => {
  const { shareService } = await import('../src/shareService');
  failed = b.value;
  const result = await shareService(client, saved, [a, b]);
  generation++;
  failed = '';
  client.setQueryData(['services'], [{ ...saved, target_generation: generation, shared_with: [] }]);
  const retry = await shareService(client, result.service, result.failed.map(({ recipient }) => recipient));
  expect(retry.failed[0].error).toMatchObject({ detail: { code: 'GRANT_STALE' } });
  expect(retry.failed.map(({ recipient }) => recipient)).toEqual([b]);
});

test('runtime failure is reported once per selected device without issuing grants', async () => {
  const { pendingSharesQuery, shareService } = await import('../src/shareService');
  failed = '/runtime/start';
  const result = await shareService(client, saved, [a, b]);
  expect(result.failed.map((item) => item.recipient)).toEqual([a, b]);
  expect(requests).toEqual(['POST /api/v1/runtime/start']);
  failed = '';
  await shareService(client, saved, [a]);
  expect(client.getQueryData(pendingSharesQuery().queryKey)?.map((item) => item.peerId)).toEqual([b.value]);
});

test('granting a service uses the current runtime snapshot', async () => {
  const { shareService } = await import('../src/shareService');
  client.setQueryData(['node'], { runtime: 'running' });
  await shareService(client, { ...saved, id: 'existing' }, [b]);
  expect(requests).toEqual(['PUT /api/v1/services/existing/grants/peer-b']);
});

test('a new pairing needs a fresh selection while the share dialog is open, including after failure', async () => {
  const { selectShare, reviewShare, shareService } = await import('../src/shareService');
  const service = { ...saved, shared_with: [] };
  const selected = selectShare(service, [b]);
  failed = b.value;
  const result = await shareService(client, service, reviewShare(selected, service, [a, b]).recipients);
  const retry = selectShare(service, result.failed.map(({ recipient }) => recipient));
  failed = '';
  pairingB = 'repaired';
  const replacement = { ...b, device: { ...b.device, pairing_id: pairingB } };
  expect(reviewShare(selected, service, [replacement]).recipients).toEqual([]);
  const refreshed = reviewShare(retry, service, [a, replacement]);
  expect(refreshed.recipients).toEqual([]);
  const explicit = refreshed.choose([b.value]);
  const renamed = { ...replacement, label: 'Renamed' };
  const { recipients } = reviewShare(explicit, service, [a, renamed]);
  expect(recipients).toEqual([renamed]);
  expect((await shareService(client, service, recipients)).failed).toEqual([]);
  expect(bodies).toEqual([
    { target_generation: 1, pairing_id: 'pair-b' },
    { target_generation: 1, pairing_id: 'repaired' },
  ]);
});

test('target changes include older selections in a mixed retry and ignore unavailable recipients', async () => {
  const { reviewShare, selectShare } = await import('../src/shareService');
  const updated = { ...saved, target_generation: 2, shared_with: [] };
  const initial = selectShare(saved, []);
  expect(reviewShare(initial, updated, []).changed).toBe(true);
  const retry = selectShare(updated, [], [
    { serviceId: saved.id, generation: 2, peerId: a.value, pairingId: a.device.pairing_id },
    { serviceId: saved.id, generation: 1, peerId: b.value, pairingId: b.device.pairing_id },
  ]);
  const selection = reviewShare(retry, updated, [a, b]);
  expect(selection.changed).toBe(true);
  expect(reviewShare(selection.choose([b.value]), updated, [a, b]).changed).toBe(true);
  const granted = { ...updated, shared_with: [{ peer_id: b.value, name: b.label }] };
  const filtered = reviewShare(retry, granted, [a, b]);
  expect(filtered.recipients).toEqual([a]);
  expect(filtered.changed).toBe(false);
  expect(reviewShare(retry, updated, [a, { ...b, device: { ...b.device, guest: true } }]).candidates).toEqual([a]);
});

test('link creation sends the reviewed target even when the service cache changes before forwarding starts', async () => {
  const { createShareLink } = await import('../src/shareService');
  const options = { duration: 'week' as const, max_devices: 3, lan: true };
  const request = createShareLink(client, saved, options);
  const updated = { ...saved, target_generation: ++generation, shared_with: [] };
  client.setQueryData(['services'], [updated]);
  await expect(request).rejects.toMatchObject({ detail: { code: 'GRANT_STALE' } });
  expect((await createShareLink(client, updated, options)).text).toBe('link');
  expect(bodies).toEqual([
    { ...options, service_id: saved.id, target_generation: 1 },
    { ...options, service_id: saved.id, target_generation: 2 },
  ]);
});

test('claiming or joining a program before it listens completes with no entries', async () => {
  const { joinService } = await import('../src/joinService');
  const service = { peer_id: a.value, service_id: saved.id };
  const joined = { status: 'joined', entries: [] };
  expect(await joinService(client, { ...service, invitation: 'link' })).toEqual(joined);
  expect(await joinService(client, service)).toEqual(joined);
  expect(requests).toEqual(['POST /api/v1/runtime/start', 'POST /api/v1/share-links/claim', 'POST /api/v1/entries']);
  expect(bodies).toEqual([{ invitation: 'link' }, service]);
});

test('resuming after script approval still targets the saved group', async () => {
  const { joinService } = await import('../src/joinService');
  const service = { peer_id: a.value, service_id: saved.id };
  access = 'approval';
  const approval = await joinService(client, { ...service, resumeId: 'paused' });
  if (approval.status !== 'approval') throw new Error('Expected approval');
  access = { ...service, entries: [], conflicts: [] };
  expect((await joinService(client, approval.request)).status).toBe('joined');
  expect(requests).toEqual(['POST /api/v1/runtime/start', 'PATCH /api/v1/entries/paused', 'PATCH /api/v1/entries/paused']);
});

test('approval and port conflicts keep a join pending and preserve partial success', async () => {
  const { joinService } = await import('../src/joinService');
  const service = { peer_id: a.value, service_id: saved.id };
  access = 'approval';
  const approval = await joinService(client, { ...service, invitation: 'link' });
  if (approval.status !== 'approval') throw new Error('Expected approval');
  const entries = [{ ...service, id: 'one', endpoint_id: 'web', primary: true, protocol: 'tcp' as const,
    listen_addr: '127.0.0.1:8080', enabled: true, status: 'listening' as const, access: 'ready' as const, discovered: false }];
  const conflicts = [{ endpoint_id: 'two', port: 8081, suggested_port: 8082 }];
  access = { ...service, entries, conflicts };
  const next = await joinService(client, approval.request);
  if (next.status !== 'conflict') throw new Error('Expected port conflict');
  expect(next.conflicts).toEqual(conflicts);
  expect(client.getQueryData(['entries'])).toEqual(entries);

  const ports = [{ endpoint_id: 'two', port: 8082 }];
  const other = { ...entries[0], id: 'two', endpoint_id: 'two', listen_addr: '127.0.0.1:8082' };
  access = { ...service, entries: [other], conflicts: [] };
  const poll = Promise.withResolvers<typeof entries>();
  const previous = client.prefetchQuery({ queryKey: ['entries'], queryFn: () => poll.promise });
  expect(await joinService(client, { ...next.request, ports })).toEqual({ status: 'joined', entries: [other] });
  poll.resolve(entries);
  await previous;
  expect(requests).toEqual(['POST /api/v1/runtime/start', 'POST /api/v1/share-links/claim', 'POST /api/v1/entries', 'POST /api/v1/entries']);
  expect(bodies).toEqual([{ invitation: 'link' }, service, { ...service, ports }]);
  expect(client.getQueryData(['entries'])).toEqual([...entries, other]);
});
