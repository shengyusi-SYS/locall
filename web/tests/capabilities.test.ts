import { afterEach, beforeEach, expect, test } from 'bun:test';
import { capabilities } from '../src/capabilities';

const windowDescriptor = Object.getOwnPropertyDescriptor(globalThis, 'window');
const navigatorDescriptor = Object.getOwnPropertyDescriptor(globalThis, 'navigator');
beforeEach(() => {
  Object.defineProperty(globalThis, 'window', { configurable: true, writable: true, value: {} });
  Object.defineProperty(globalThis, 'navigator', { configurable: true, value: {} });
});
afterEach(() => {
  if (windowDescriptor) Object.defineProperty(globalThis, 'window', windowDescriptor);
  else Reflect.deleteProperty(globalThis, 'window');
  if (navigatorDescriptor) Object.defineProperty(globalThis, 'navigator', navigatorDescriptor);
  else Reflect.deleteProperty(globalThis, 'navigator');
});

test('dismissing the native share sheet is a normal completion for invitations and diagnostics', async () => {
  window.locallHost = { shareText: async () => { throw new Error('Share canceled'); } };
  await expect(capabilities.share('invitation')).resolves.toBeUndefined();
  await expect(capabilities.exportText('{}', 'diagnostics.json', '诊断')).resolves.toBeUndefined();
});

test('dismissing the browser share sheet is also a normal completion', async () => {
  Object.defineProperty(globalThis, 'navigator', { configurable: true, value: {
    share: async () => { throw new DOMException('User aborted sharing', 'AbortError'); },
  } });
  await expect(capabilities.share('invitation')).resolves.toBeUndefined();
});

test('a real native sharing failure remains visible to the caller', async () => {
  const error = new Error('No activity available');
  window.locallHost = { shareText: async () => { throw error; } };
  await expect(capabilities.share('invitation')).rejects.toBe(error);
  await expect(capabilities.exportText('{}', 'diagnostics.json', '诊断')).rejects.toBe(error);
});
