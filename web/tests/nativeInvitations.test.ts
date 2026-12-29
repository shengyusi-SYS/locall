import { afterEach, beforeEach, expect, test } from 'bun:test';
import { createNativeInbox } from '../src/nativeInvitations';
import config from '../../mobile/capacitor.config';

const originalWindow = Object.getOwnPropertyDescriptor(globalThis, 'window');
const key = 'locall:incoming-invitations';
const values = new Map<string, string>();
const inbox = () => createNativeInbox(async () => {});

beforeEach(() => {
  values.clear();
  Object.defineProperty(globalThis, 'window', { configurable: true, value: {
    sessionStorage: {
      getItem: (name: string) => values.get(name) ?? null,
      setItem: (name: string, value: string) => { values.set(name, value); },
      removeItem: (name: string) => { values.delete(name); },
    },
  } });
});

afterEach(() => {
  if (originalWindow) Object.defineProperty(globalThis, 'window', originalWindow);
  else Reflect.deleteProperty(globalThis, 'window');
});

test('both platforms disable bridge argument logging even in debug builds', () => {
  expect(config.android?.loggingBehavior ?? config.loggingBehavior).toBe('none');
  expect(config.ios?.loggingBehavior ?? config.loggingBehavior).toBe('none');
});

test('upgrading rewrites old share text and drops a consumed launch without replaying it', async () => {
  const link = 'locall://invite/v2/pending';
  const consumed = 'locall://invite/share/consumed';
  values.set(key, JSON.stringify({ launchKey: consumed, pending: ['unrelated', `personal message ${link}`, link] }));
  const migrated = inbox();
  migrated.launch(consumed);
  expect(await migrated.host.getPendingInvitations()).toEqual([link]);
  expect(values.get(key)).not.toContain('unrelated');
  expect(values.get(key)).not.toContain('personal message');
  expect(values.get(key)).not.toContain(consumed);
  await migrated.host.acknowledgeInvitation(link);
  expect(values.get(key)).not.toContain(link);
});

test('encoded links remain readable next to a literal percent, with the same payload limit as the core', async () => {
  const incoming = inbox();
  const encoded = 'locall://invite/share/a-b_c';
  incoming.open(`100% ready: ${encodeURIComponent(encoded)}`);
  incoming.open(`locall://invite/v2/${'x'.repeat(16 * 1024 + 1)}`);
  expect(await incoming.host.getPendingInvitations()).toEqual([encoded]);
});

test('a failed storage rewrite cannot leave the previous share behind', async () => {
  const link = 'locall://invite/share/private';
  values.set(key, JSON.stringify({ pending: [`private message ${link}`] }));
  window.sessionStorage.setItem = () => { throw new Error('quota exceeded'); };
  const incoming = inbox();
  expect(values.has(key)).toBe(false);
  expect(await incoming.host.getPendingInvitations()).toEqual([link]);
  await incoming.host.acknowledgeInvitation(link);
  expect(await incoming.host.getPendingInvitations()).toEqual([]);
});

test('the inbox bounds retained invitations and discards expired records across reloads', async () => {
  const incoming = inbox();
  const links = Array.from({ length: 33 }, (_, i) => `locall://invite/share/link-${i}`);
  links.forEach(incoming.open);
  expect(await inbox().host.getPendingInvitations()).toEqual(links.slice(-32));
  values.set(key, JSON.stringify({ pending: [[links[0], Date.now() - 1]] }));
  expect(await inbox().host.getPendingInvitations()).toEqual([]);
  expect(values.get(key)).not.toContain(links[0]);
});

test('the iOS keychain owns pending text and failed deletion retries by ID after a reload', async () => {
  const item = { id: 'record', text: 'locall://invite/v2/pairing' };
  const duplicate = { ...item, id: 'duplicate' };
  const first = createNativeInbox(async () => { throw new Error('keychain locked'); });
  first.sync([item, duplicate]);
  expect(await first.host.getPendingInvitations()).toEqual([item.text]);
  expect(values.get(key)).not.toContain(item.text);
  await first.host.acknowledgeInvitation(item.text);
  const retried: string[] = [];
  const reloaded = createNativeInbox(async (ids) => { retried.push(...ids); });
  reloaded.sync([item, duplicate]);
  expect(await reloaded.host.getPendingInvitations()).toEqual([]);
  expect(retried).toEqual([item.id, duplicate.id]);
  reloaded.sync([]);
  expect(values.get(key)).not.toContain(item.id);
  reloaded.sync([{ ...item, id: 'new' }]);
  expect(await reloaded.host.getPendingInvitations()).toEqual([item.text]);
});
