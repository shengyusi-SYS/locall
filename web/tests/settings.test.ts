import { expect, test } from 'bun:test';
import { QueryClient } from '@tanstack/react-query';
import type { Settings } from '../src/api/types';
import { pairingFinished, pairingTask } from '../src/pairingTask';
import { automaticTransport, networkEdits, networkPatch, networkValues, restoreNetworkEdits } from '../src/networkDraft';

test('the monitor round trip only restores edits, including individual tuning values', () => {
  const saved = {
    relay_urls: [], discovery_urls: [], proxy_url: 'https://old.example', direct_port: 13132,
    infrastructure_mode: 'default', transport: { ...automaticTransport, upload_mbps: 20 },
  } as Settings;
  const values = networkValues(saved);
  values.lan = false;
  values.directPort = '';
  values.transport = { ...values.transport, upload_mbps: 0, tcp_congestion: 'bbr3' };
  const dirty = (key: string) => ['lan', 'directPort', 'transport.upload_mbps', 'transport.tcp_congestion'].includes(key);
  const draft = networkEdits(values, dirty);
  expect(draft).toEqual({ lan: false, directPort: '', transport: { upload_mbps: 0, tcp_congestion: 'bbr3' } });
  const current = { ...saved, proxy_url: 'https://updated.example', transport: { ...saved.transport!, download_mbps: 80, relay_congestion: 'cubic' as const } };
  const restored = restoreNetworkEdits(networkValues(current), draft);
  expect(restored.directPort).toBe('');
  expect(restored.proxy).toBe(current.proxy_url);
  expect(restored.transport.download_mbps).toBe(80);
  expect(restored.transport.relay_congestion).toBe('cubic');

  restored.directPort = 0;
  const patch = networkPatch(restored, dirty);
  expect(JSON.parse(JSON.stringify(patch))).toEqual({ lan_discovery: false, direct_port: 0, transport: { upload_mbps: 0, tcp_congestion: 'bbr3' } });
});

async function withApi(fetch: (req: Request) => Promise<Response>, check: (client: QueryClient) => Promise<void>) {
  const original = Object.getOwnPropertyDescriptor(globalThis, 'window');
  const client = new QueryClient();
  Object.defineProperty(globalThis, 'window', { configurable: true, value: {
    location: { origin: 'https://localhost' }, fetch,
  } });
  try {
    await check(client);
  } finally {
    client.clear();
    if (original) Object.defineProperty(globalThis, 'window', original);
    else Reflect.deleteProperty(globalThis, 'window');
  }
}

test('an older poll cannot undo forwarding, restart preserves startup intent, and failed writes keep saved data', async () => {
  const poll = Promise.withResolvers<void>();
  const initial = { name: 'old', runtime: 'stopped', network_pending: ['transport'] };
  const settings = { node_name: 'old', keep_running: false, network_pending: ['transport'] };
  const running = { ...initial, runtime: 'running', network_pending: [] };
  await withApi(async (request) => {
    if (request.method === 'GET') {
      await poll.promise;
      return Response.json(request.url.endsWith('/node') ? initial : settings);
    }
    if (request.method === 'POST') return Response.json(running);
    const body = await request.json();
    return body.node_name
      ? Response.json({ ...settings, node_name: body.node_name })
      : Response.json({ code: 'INVALID_ARGUMENT', message: 'invalid' }, { status: 400 });
  }, async (client) => {
    const { nodeQuery, settingsQuery, restartForwarding, saveSettings, setForwarding } = await import('../src/api/queries');
    client.setQueryData(['settings'], settings);
    const reads = Promise.allSettled([client.fetchQuery(nodeQuery), client.fetchQuery(settingsQuery)]);
    await setForwarding(client, true);
    poll.resolve();
    await reads;
    expect(client.getQueryData(['node'])).toEqual(running);
    expect(client.getQueryData(['settings'])).toMatchObject({ keep_running: true, network_pending: [] });

    client.setQueryData(['settings'], settings);
    await restartForwarding(client);
    expect(client.getQueryData(['settings'])).toMatchObject({ keep_running: false, network_pending: [] });
    const saved = await saveSettings(client, { node_name: 'updated' });
    expect(client.getQueryData(['node'])).toMatchObject({ name: 'updated' });
    await expect(saveSettings(client, { management_listen: 'invalid' })).rejects.toMatchObject({ detail: { code: 'INVALID_ARGUMENT' } });
    expect(client.getQueryData(['settings'])).toEqual(saved);
  });
});

test('the local deadline cannot close a committed pairing or stop polling', () => {
  const pending = { state: 'waiting_peer', local_committed: false, remote_confirmed: true } as const;
  expect(pairingTask(pending, true).closed).toBe(true);
  expect(pairingFinished(pending)).toBe(false);
  expect(pairingTask({ ...pending, local_committed: true }, true).waiting).toBe(true);
});

test('late reads cannot undo a login and a slow confirmation cannot reopen a completed pairing', async () => {
  const confirmation = Promise.withResolvers<Response>();
  const poll = Promise.withResolvers<boolean>();
  await withApi(() => confirmation.promise, async (client) => {
    const { confirmPairing, replaceSnapshot } = await import('../src/api/queries');
    const read = client.prefetchQuery({ queryKey: ['session'], queryFn: () => poll.promise });
    await replaceSnapshot(client, ['session'], true);
    poll.resolve(false);
    await read;
    expect(client.getQueryData(['session'])).toBe(true);

    client.setQueryData(['node'], { runtime: 'running' });
    const request = confirmPairing(client, 'test');
    const key = ['pairing', 'test'];
    const completed = { state: 'completed', local_confirmed: true };
    client.setQueryData(key, completed);
    confirmation.resolve(Response.json({ state: 'waiting_peer', local_confirmed: true }));
    await request;
    expect(client.getQueryData(key)).toEqual(completed);
  });
});
