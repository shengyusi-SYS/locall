import { setLanguage } from '../src/i18n';
import { beforeAll, beforeEach, expect, mock, test } from 'bun:test';

const appListeners = new Map<string, (event: any) => void>();
const appearance = new EventTarget();
const barStyles: string[] = [];
const scannerListeners = new Map<string, (event: any) => void>();
let shareListener: ((event: { texts: string[] }) => void) | undefined;
let response = { status: 200, data: { ok: true } as unknown, headers: { 'content-type': 'application/json' }, url: 'http://127.0.0.1:3210/api/v1/node' };
let resumeCalls = 0;
let failAcknowledgement = false;
let sharedInvitations: { id: string; text: string }[] = [];
let openedUrls: string[] = [];
let startError: unknown;
let photoError: unknown;
let imageError: unknown;
let scanStartError: unknown;
let scanStartWait: Promise<void> | undefined;
let scanStopCalls = 0;
let historyBackCalls = 0;
let minimizeCalls = 0;
let scannerListenerRemovalError = false;

mock.module('@capacitor/browser', () => ({ Browser: { open: async ({ url }: { url: string }) => { openedUrls.push(url); } } }));

mock.module('@capacitor/app', () => ({ App: {
  getLaunchUrl: async () => ({ url: 'locall://invite?invitation=launch-token' }),
  addListener: async (name: string, listener: (event: any) => void) => {
    appListeners.set(name, listener);
    return { remove: async () => { appListeners.delete(name); } };
  },
  minimizeApp: async () => { minimizeCalls++; },
} }));
mock.module('@capacitor/core', () => ({
  Capacitor: { isNativePlatform: () => true, getPlatform: () => 'android' },
  SystemBarsStyle: { Dark: 'DARK', Light: 'LIGHT' },
  SystemBars: { setStyle: async ({ style }: { style: string }) => { barStyles.push(style); } },
  CapacitorHttp: { request: async () => response },
  registerPlugin: () => ({
    initialize: async () => ({ managementUrl: 'http://127.0.0.1:3210', state: 'stopped' }),
    resume: async () => {
      resumeCalls++;
      if (startError) throw startError;
      return { managementUrl: 'http://127.0.0.1:3210', state: 'running', setupToken: 'trusted-local-token', sharedInvitations };
    },
    acknowledgeInvitations: async ({ ids }: { ids: string[] }) => {
      if (failAcknowledgement) throw new Error('share storage unavailable');
      sharedInvitations = sharedInvitations.filter(({ id }) => !ids.includes(id));
    },
  }),
}));
mock.module('@capacitor/camera', () => ({
  CameraResultType: { Uri: 'uri' }, CameraSource: { Photos: 'photos' },
  Camera: { getPhoto: async () => { if (photoError) throw photoError; return { path: 'file:///photo.jpg' }; } },
}));
mock.module('@capacitor/share', () => ({ Share: { share: async () => undefined } }));
mock.module('@capgo/capacitor-share-target', () => ({ CapacitorShareTarget: {
  addListener: async (_name: string, listener: typeof shareListener) => {
    shareListener = listener;
    return { remove: async () => { shareListener = undefined; } };
  },
} }));
mock.module('@capacitor-mlkit/barcode-scanning', () => ({
  BarcodeFormat: { QrCode: 'QR_CODE' },
  BarcodeScanner: {
    requestPermissions: async () => ({ camera: 'granted' }),
    startScan: async () => { if (scanStartError) throw scanStartError; await scanStartWait; },
    stopScan: async () => { scanStopCalls++; },
    addListener: async (name: string, listener: (event: any) => void) => {
      scannerListeners.set(name, listener);
      return { remove: async () => {
        scannerListeners.delete(name);
        if (scannerListenerRemovalError) throw new Error('Bridge disposed');
      } };
    },
    readBarcodesFromImage: async () => { if (imageError) throw imageError; return { barcodes: [{ rawValue: 'image-token' }] }; },
    openSettings: async () => undefined,
  },
}));

const storage = new Map<string, string>();
const fakeWindow = Object.assign(new EventTarget(), {
  matchMedia: (query: string) => query === '(prefers-color-scheme: dark)' ? appearance : new EventTarget(),
  location: { origin: 'https://localhost' },
  history: { state: { idx: 0 }, back: () => { historyBackCalls++; } },
  sessionStorage: {
    getItem: (key: string) => storage.get(key) ?? null,
    setItem: (key: string, value: string) => { storage.set(key, value); },
  },
});
let openMenu: { click(): void } | undefined;
const buttons: Array<{ onclick?: () => void }> = [];
Object.assign(globalThis, {
  window: fakeWindow,
  HTMLElement: class {},
  document: {
    activeElement: null,
    querySelector: (selector: string) => selector.includes('menu') ? openMenu : null,
    body: { classList: { add() {}, remove() {} }, append() {} },
    createElement: () => {
      const button = { remove() {}, focus() {}, onclick: undefined };
      buttons.push(button);
      return button;
    },
  },
});

const tick = () => new Promise((resolve) => setTimeout(resolve, 0));
const host = () => window.locallHost!;
beforeAll(async () => {
  setLanguage('zh-CN');
  const { initializeNativeCapabilities } = await import('../src/native');
  await initializeNativeCapabilities();
});
beforeEach(() => {
  response = { status: 200, data: { ok: true }, headers: { 'content-type': 'application/json' }, url: 'http://127.0.0.1:3210/api/v1/node' };
  openedUrls = [];
  startError = undefined; photoError = undefined; imageError = undefined;
  resumeCalls = 0;
  scanStartError = undefined; scanStartWait = undefined; scannerListenerRemovalError = false;
  historyBackCalls = 0; minimizeCalls = 0;
  fakeWindow.history.state = { idx: 0 };
});

test('Android system bars follow theme changes without restarting the app', () => {
  for (const matches of [true, false]) appearance.dispatchEvent(Object.assign(new Event('change'), { matches }));
  expect(barStyles).toEqual(['DARK', 'LIGHT']);
});

test('acknowledges the normalized cold-start invitation', async () => {
  expect(await host().getPendingInvitations!()).toContain('launch-token');
  await host().acknowledgeInvitation!('launch-token');
  expect(await host().getPendingInvitations!()).not.toContain('launch-token');
});

test('keeps incoming invitations while the authenticated UI is unmounted', async () => {
  shareListener?.({ texts: ['locall://invite?invite=shared-token'] });
  appListeners.get('appUrlOpen')?.({ url: 'locall://invite?invitation=warm-token' });
  const pending = await host().getPendingInvitations!();
  expect(pending).toContain('shared-token');
  expect(pending).toContain('warm-token');
});

test('normalizes shared links before delivering them to the UI', async () => {
  const received: string[] = [];
  const remove = host().onInvitation!((value) => received.push(value));
  await tick();
  shareListener?.({ texts: ['locall://invite?invite=another-token'] });
  expect(received).toEqual(['another-token']);
  remove();
});

test('does not start native forwarding before the HTTP route authenticates', async () => {
  response.status = 401;
  const result = await host().fetch!('/api/v1/runtime/start', { method: 'POST' });
  expect(result.status).toBe(401);
  expect(resumeCalls).toBe(0);
});

test('keeps native lifecycle failure codes in an API response', async () => {
  startError = { code: 'IDENTITY_UNAVAILABLE', message: 'Identity unavailable' };
  const result = await host().fetch!('/api/v1/runtime/start', { method: 'POST' });
  expect(result.status).toBe(503);
  expect(await result.json()).toEqual(startError);
});

test('applies keep-running settings through native lifecycle only after HTTP authorization', async () => {
  const update = (keep_running: boolean) => host().fetch!('/api/v1/settings', {
    method: 'PATCH', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ keep_running }),
  });
  response.status = 401;
  expect((await update(true)).status).toBe(401);
  expect((await update(false)).status).toBe(401);
  expect(resumeCalls).toBe(0);
  response.status = 200;
  await update(true);
  await update(false);
  expect(resumeCalls).toBe(1);
});

test('HTTP owns startup and stop, only start resumes the host and reports its active state', async () => {
  response.data = { supported: true, enabled: true };
  expect(await (await host().fetch!('/api/v1/hosting', {
    method: 'PATCH', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ enabled: true }),
  })).json()).toEqual(response.data);
  response.data = { runtime: 'stopped' };
  await host().fetch!('/api/v1/runtime/stop', { method: 'POST' });
  expect(resumeCalls).toBe(0);
  const result = await host().fetch!('/api/v1/runtime/start', { method: 'POST' });
  expect(await result.json()).toMatchObject({ runtime: 'running' });
  expect(resumeCalls).toBe(1);
});

test('foreground recovery resumes saved intent and refreshes the local credential', async () => {
  appListeners.get('appStateChange')!({ isActive: true });
  await tick();
  expect(resumeCalls).toBe(1);
  expect(host().setupToken).toBe('trusted-local-token');
});

test('iOS shares survive resume until accepted or dismissed, including duplicate deliveries', async () => {
  const first = 'locall://invite/share/first';
  const second = { id: 'b', text: 'locall://invite/v2/second' };
  const message = `接受邀请 ${first}`;
  const delivered: string[] = [];
  const remove = host().onInvitation!((text) => delivered.push(text));
  sharedInvitations = [
    { id: 'a', text: message }, second, { id: 'c', text: first },
    { id: 'd', text: `locall://invite?invite=${encodeURIComponent(first)}` },
  ];
  appListeners.get('appStateChange')!({ isActive: true });
  await tick();
  expect(delivered).toEqual([message, second.text]);
  expect(sharedInvitations).toHaveLength(4);
  failAcknowledgement = true;
  await host().acknowledgeInvitation!(first);
  failAcknowledgement = false;
  expect(await host().getPendingInvitations!()).not.toContain(message);
  appListeners.get('appStateChange')!({ isActive: true });
  await tick();
  remove();
  expect(delivered).toEqual([message, second.text]);
  expect(sharedInvitations).toEqual([second]);
  await host().acknowledgeInvitation!(second.text);

  sharedInvitations = [{ id: 'new', text: first }];
  appListeners.get('appStateChange')!({ isActive: true });
  await tick();
  expect(await host().getPendingInvitations!()).toContain(first);
  await host().acknowledgeInvitation!(first);
  expect(sharedInvitations).toEqual([]);
});

test('constructs no body for a HEAD response or a null-body status', async () => {
  const head = await host().fetch!('/api/v1/node', { method: 'HEAD' });
  expect(await head.text()).toBe('');
  response.status = 205;
  expect(await (await host().fetch!('/api/v1/node')).text()).toBe('');
});

test('preserves response content type without duplicate header values', async () => {
  expect((await host().fetch!('/api/v1/node')).headers.get('content-type')).toBe('application/json');
});

test('preserves a non-JSON error body', async () => {
  response = { status: 502, data: 'Service unavailable', headers: { 'content-type': 'text/plain' }, url: response.url };
  const result = await host().fetch!('/api/v1/node');
  expect(result.headers.get('content-type')).toBe('text/plain');
  expect(await result.text()).toBe('Service unavailable');
});

test('handles a native gallery cancellation without displaying an error', async () => {
  photoError = { message: 'User cancelled photos app' };
  expect(await host().readQrImage!()).toBeNull();
});

test('turns image decoder failures into a useful capability error', async () => {
  imageError = new Error('Decoder unavailable');
  await expect(host().readQrImage!()).rejects.toThrow('无法读取此相片');
});

test('uses router history when Android WebView canGoBack is false', () => {
  fakeWindow.history.state = { idx: 1 };
  appListeners.get('backButton')!({ canGoBack: false });
  expect(historyBackCalls).toBe(1);
  expect(minimizeCalls).toBe(0);
});

test('a scanner runtime failure ends the scan and restores the page', async () => {
  const scan = host().scanQr!();
  await tick();
  expect(scannerListeners.has('scanError')).toBe(true);
  scannerListeners.get('scanError')!({ message: 'Camera disconnected' });
  await expect(scan).rejects.toThrow('无法启动相机');
  expect(scanStopCalls).toBeGreaterThan(0);
});

test('a scanner startup failure also removes listeners if their bridge cleanup fails', async () => {
  scanStartError = new Error('No camera');
  scannerListenerRemovalError = true;
  await expect(host().scanQr!()).rejects.toThrow('无法启动相机');
  expect(scannerListeners.size).toBe(0);
});

test('cancellation waits for a pending native preview start before allowing another scan', async () => {
  let completeStart!: () => void;
  scanStartWait = new Promise((resolve) => { completeStart = resolve; });
  let settled = false;
  const scan = host().scanQr!().then((value) => { settled = true; return value; });
  await tick();
  buttons.at(-1)!.onclick!();
  await tick();
  expect(settled).toBe(false);
  completeStart();
  expect(await scan).toBeNull();
});

test('back closes an open menu before the dialog and route history', () => {
  const calls: string[] = [];
  const removePage = host().onBackButton!(() => { calls.push('page'); return true; });
  const removeModal = host().onBackButton!(() => { calls.push('modal'); return true; });
  fakeWindow.history.state = { idx: 1 };
  openMenu = { click() { calls.push('menu'); openMenu = undefined; } };
  appListeners.get('backButton')!({ canGoBack: true });
  appListeners.get('backButton')!({ canGoBack: true });
  expect(calls).toEqual(['menu', 'modal']);
  expect(historyBackCalls).toBe(0);
  removePage(); removeModal();
});

test('restores unconsumed invitations after a WebView reload without replaying the acknowledged launch', async () => {
  shareListener?.({ texts: ['reload-token'] });
  const { initializeNativeCapabilities } = await import('../src/native?reload');
  await initializeNativeCapabilities();
  const pending = await host().getPendingInvitations!();
  expect(pending).toContain('reload-token');
  expect(pending).not.toContain('launch-token');
  appListeners.get('appUrlOpen')!({ url: 'locall://invite?invitation=launch-token' });
  expect(await host().getPendingInvitations!()).toContain('launch-token');
  await host().acknowledgeInvitation!('launch-token');
});


test('opens a shared Web URL through the official native browser adapter', async () => {
  await host().openUrl!('http://127.0.0.1:41001/app');
  expect(openedUrls).toEqual(['http://127.0.0.1:41001/app']);
});
