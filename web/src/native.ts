import { t } from './i18n';
import { App } from '@capacitor/app';
import { Browser } from '@capacitor/browser';
import { Camera, CameraResultType, CameraSource } from '@capacitor/camera';
import { Capacitor, CapacitorHttp, registerPlugin, SystemBars, SystemBarsStyle } from '@capacitor/core';
import type { PluginListenerHandle } from '@capacitor/core';
import { Share } from '@capacitor/share';
import { BarcodeFormat, BarcodeScanner } from '@capacitor-mlkit/barcode-scanning';
import { CapacitorShareTarget } from '@capgo/capacitor-share-target';
import { CapabilityError, isCapabilityCancellation } from './capabilities';

interface HostStatus { managementUrl?: string; state: string; lastError?: { code: string; message: string } }
type SharedInvitation = { id: string; text: string };
interface HostStart extends HostStatus { managementUrl: string; setupToken?: string; sharedInvitations?: SharedInvitation[] }
interface NativeHosting { supported: boolean; enabled: boolean; reason?: string }
const NodeHost = registerPlugin<{
  initialize(): Promise<HostStart>;
  resume(): Promise<HostStart>;
  acknowledgeInvitations(options: { ids: string[] }): Promise<void>;
  start(): Promise<HostStart>;
  status(): Promise<HostStatus>;
  stop(): Promise<{ state: string }>;
  getHosting(): Promise<NativeHosting>;
  setHosting(options: { enabled: boolean }): Promise<NativeHosting>;
}>('NodeHost');

let managementUrl: string;
let cancelScan: (() => void) | undefined;
let scanInProgress = false;
const invitationListeners = new Set<(text: string) => void>();
const backHandlers = new Set<() => boolean>();
const pendingInvitations = new Set<string>();
const handledInvitations = new Set<string>();
let sharedInvitations: SharedInvitation[] = [];
const invitationStorageKey = 'locall:incoming-invitations';

function invitationFromLink(value: string) {
  value = value.trim();
  try {
    const url = new URL(value);
    return url.searchParams.get('invitation') ?? url.searchParams.get('invite') ?? value;
  } catch { return value; }
}

function persistInvitations() {
  try {
    window.sessionStorage.setItem(invitationStorageKey, JSON.stringify({
      pending: [...pendingInvitations], handled: [...handledInvitations],
    }));
  } catch { /* Keep receiving in memory when WebView storage is unavailable. */ }
}

function restoreInvitations() {
  try {
    const saved: unknown = JSON.parse(window.sessionStorage.getItem(invitationStorageKey) ?? 'null');
    if (!saved || typeof saved !== 'object') return;
    if ('handled' in saved && Array.isArray(saved.handled)) {
      saved.handled.filter((value): value is string => typeof value === 'string').forEach((value) => handledInvitations.add(value));
    }
    if ('pending' in saved && Array.isArray(saved.pending)) {
      saved.pending.filter((value): value is string => typeof value === 'string' && !handledInvitations.has(value)).forEach((value) => pendingInvitations.add(value));
    }
  } catch { /* A stale storage value must not prevent native initialization. */ }
}

function receiveInvitation(value: string) {
  const text = invitationFromLink(value);
  if (!text || handledInvitations.has(text) || pendingInvitations.has(text)) return;
  pendingInvitations.add(text);
  persistInvitations();
  invitationListeners.forEach((listener) => listener(text));
}

function readSharedInvitations({ sharedInvitations: items }: HostStart) {
  if (!items) return;
  sharedInvitations = items;
  sharedInvitations.forEach(({ text }) => receiveInvitation(text));
  void clearHandledShares();
}

async function clearHandledShares() {
  const ids = sharedInvitations.filter(({ text }) => handledInvitations.has(text)).map(({ id }) => id);
  if (!ids.length) return;
  sharedInvitations = sharedInvitations.filter(({ id }) => !ids.includes(id));
  await NodeHost.acknowledgeInvitations({ ids }).catch(() => { /* Retry on resume. */ });
}

function setManagementUrl(value: string) {
  const url = new URL(value);
  if (!['http:', 'https:'].includes(url.protocol) || !['127.0.0.1', '[::1]', 'localhost'].includes(url.hostname)
    || url.username || url.password) throw new Error('NodeHost returned an invalid loopback management URL');
  managementUrl = url.href;
}

function lifecycleError(error: unknown): Response {
  const detail = error && typeof error === 'object' ? error : {};
  return Response.json({
    code: 'code' in detail && typeof detail.code === 'string' ? detail.code : 'HOST_UNAVAILABLE',
    message: 'message' in detail && typeof detail.message === 'string' ? detail.message : t('native.unavailable'),
  }, { status: 503 });
}

async function nativeFetch(input: RequestInfo | URL, init?: RequestInit): Promise<Response> {
  const original = input instanceof Request ? input : new Request(new URL(String(input), window.location.origin), init);
  const request = input instanceof Request && init ? new Request(original, init) : original;
  const path = new URL(request.url);
  if (path.origin !== window.location.origin || !path.pathname.startsWith('/api/v1/')) throw new Error('Native HTTP only supports the local management API');
  if (request.signal.aborted) throw request.signal.reason ?? new DOMException('The request was aborted.', 'AbortError');
  const url = new URL(`${path.pathname}${path.search}`, managementUrl);
  const requestHeaders = new Headers(request.headers);
  requestHeaders.set('Origin', window.location.origin);
  const headers = Object.fromEntries(requestHeaders.entries());
  let data: unknown;
  if (request.method !== 'GET' && request.method !== 'HEAD') {
    const body = await request.text();
    if (body) data = request.headers.get('content-type')?.includes('application/json') ? JSON.parse(body) : body;
  }
  const result = await CapacitorHttp.request({
    // The native plugin still parses an application/json response as JSON.
    // Asking for text preserves non-JSON errors (including on iOS).
    url: url.href, method: request.method, headers, data, responseType: 'text',
    connectTimeout: 10000, readTimeout: 30000, disableRedirects: true,
  });
  if (result.status >= 200 && result.status < 300) {
    // The HTTP route owns authentication and business errors. Only a successful
    // command may update the native foreground-service lifecycle.
    try {
      const keepRunning = request.method === 'PATCH' && path.pathname === '/api/v1/settings'
        && data && typeof data === 'object' && 'keep_running' in data && typeof data.keep_running === 'boolean'
        ? data.keep_running : undefined;
      if ((request.method === 'POST' && path.pathname === '/api/v1/runtime/start') || keepRunning === true) {
        const status = await NodeHost.start();
        if (status.managementUrl) setManagementUrl(status.managementUrl);
        if (status.lastError) return lifecycleError(status.lastError);
        if (status.state === 'failed') return lifecycleError({ code: 'HOST_UNAVAILABLE', message: t('native.failed') });
      }
      if ((request.method === 'POST' && path.pathname === '/api/v1/runtime/stop') || keepRunning === false) await NodeHost.stop();
      if (path.pathname === '/api/v1/hosting') {
        if (request.method === 'GET') return Response.json(await NodeHost.getHosting());
        if (request.method === 'PATCH' && data && typeof data === 'object' && 'enabled' in data && typeof data.enabled === 'boolean') {
          return Response.json(await NodeHost.setHosting({ enabled: data.enabled }));
        }
      }
    } catch (error) { return lifecycleError(error); }
  }
  const responseHeaders = new Headers(result.headers);
  const isJson = responseHeaders.get('content-type')?.includes('json');
  const body = request.method === 'HEAD' || [204, 205, 304].includes(result.status)
    ? null : isJson || typeof result.data !== 'string' ? JSON.stringify(result.data) : result.data;
  return new Response(body, { status: result.status, headers: responseHeaders });
}

async function scanQr(): Promise<string | null> {
  if (scanInProgress) throw new CapabilityError(t('native.inProgress'));
  scanInProgress = true;
  let permission;
  try { permission = await BarcodeScanner.requestPermissions(); }
  catch { scanInProgress = false; throw new CapabilityError(t('native.camera')); }
  if (permission.camera !== 'granted' && permission.camera !== 'limited') {
    scanInProgress = false;
    throw new CapabilityError(t('native.permission'));
  }
  return new Promise((resolve, reject) => {
    let finished = false;
    let previewStart: Promise<void> | undefined;
    const handles: PluginListenerHandle[] = [];
    const previousFocus = document.activeElement;
    const close = document.createElement('button');
    close.type = 'button'; close.className = 'scanner-cancel'; close.textContent = t('native.cancel');
    const finish = async (value: string | null, error?: unknown) => {
      if (finished) return;
      finished = true;
      document.body.classList.remove('barcode-scanner-active'); close.remove();
      // A late native start must finish before stopping it and releasing this
      // session, otherwise it could reopen the camera or stop a newer scan.
      await previewStart?.catch(() => undefined);
      await BarcodeScanner.stopScan().catch(() => undefined);
      await Promise.allSettled(handles.map((handle) => handle.remove()));
      cancelScan = undefined; scanInProgress = false;
      if (previousFocus instanceof HTMLElement && previousFocus.isConnected) previousFocus.focus();
      if (error) reject(new CapabilityError(t('native.camera'))); else resolve(value);
    };
    close.onclick = () => { void finish(null); };
    cancelScan = () => { void finish(null); };
    document.body.classList.add('barcode-scanner-active'); document.body.append(close); close.focus();
    void (async () => {
      const keepHandle = async (handle: PluginListenerHandle) => {
        if (finished) await handle.remove().catch(() => undefined);
        else handles.push(handle);
      };
      await keepHandle(await BarcodeScanner.addListener('barcodesScanned', ({ barcodes }) => {
        const value = barcodes.find((barcode) => barcode.rawValue)?.rawValue;
        if (value) void finish(value);
      }));
      if (finished) return;
      await keepHandle(await BarcodeScanner.addListener('scanError', (error) => { void finish(null, error); }));
      if (finished) return;
      previewStart = BarcodeScanner.startScan({ formats: [BarcodeFormat.QrCode] });
      await previewStart;
    })().catch((error: unknown) => { void finish(null, error); });
  });
}

async function readQrImage(): Promise<string | null> {
  let photo;
  try { photo = await Camera.getPhoto({ source: CameraSource.Photos, resultType: CameraResultType.Uri, quality: 100, correctOrientation: true }); }
  catch (error) {
    if (isCapabilityCancellation(error)) return null;
    throw new CapabilityError(t('native.photos'));
  }
  if (!photo.path) throw new CapabilityError(t('native.read'));
  let result;
  try { result = await BarcodeScanner.readBarcodesFromImage({ path: photo.path, formats: [BarcodeFormat.QrCode] }); }
  catch { throw new CapabilityError(t('native.invalid')); }
  const value = result.barcodes.find((barcode) => barcode.rawValue)?.rawValue;
  if (!value) throw new CapabilityError(t('native.noQr'));
  return value;
}

export async function initializeNativeCapabilities() {
  if (!Capacitor.isNativePlatform()) return;
  if (Capacitor.getPlatform() === 'android') {
    // Android caches the resolved bar style across uiMode changes in the same activity.
    window.matchMedia('(prefers-color-scheme: dark)').addEventListener('change', ({ matches }) => {
      void SystemBars.setStyle({ style: matches ? SystemBarsStyle.Dark : SystemBarsStyle.Light }).catch(() => undefined);
    });
  }
  restoreInvitations();
  // These listeners belong to the bridge, so auth screens and UI remounts
  // cannot consume an incoming event before the user has reviewed it.
  if (Capacitor.getPlatform() === 'android') {
    await CapacitorShareTarget.addListener('shareReceived', ({ texts }) => { texts.filter(Boolean).forEach(receiveInvitation); });
  }
  await App.addListener('appUrlOpen', ({ url }) => receiveInvitation(url));
  const launch = await App.getLaunchUrl();
  if (launch?.url) receiveInvitation(launch.url);
  const started = await NodeHost.initialize();
  setManagementUrl(started.managementUrl);
  readSharedInvitations(started);
  window.locallHost = {
    setupToken: started.setupToken,
    openUrl: (url) => Browser.open({ url }),
    fetch: nativeFetch,
    shareText: async (text, title = t('native.title')) => { await Share.share({ title, text, dialogTitle: title }); },
    scanQr, readQrImage, openSettings: () => BarcodeScanner.openSettings(),
    getPendingInvitations: async () => [...pendingInvitations],
    acknowledgeInvitation: async (text) => {
      const invitation = invitationFromLink(text);
      handledInvitations.add(invitation); pendingInvitations.delete(invitation); persistInvitations();
      await clearHandledShares();
    },
    onInvitation: (listener) => {
      invitationListeners.add(listener);
      return () => { invitationListeners.delete(listener); };
    },
    onBackButton: (handler) => {
      backHandlers.add(handler);
      return () => { backHandlers.delete(handler); };
    },
  };
  await App.addListener('appStateChange', ({ isActive }) => {
    if (!isActive) cancelScan?.();
    else void NodeHost.resume().then((status) => {
      if (status.managementUrl) setManagementUrl(status.managementUrl);
      if (window.locallHost) window.locallHost.setupToken = status.setupToken;
      readSharedInvitations(status);
      window.dispatchEvent(new Event('locall:refresh'));
    }).catch(() => { window.dispatchEvent(new Event('locall:refresh')); });
  });
  if (Capacitor.getPlatform() === 'android') {
    await App.addListener('backButton', () => {
      const menu = document.querySelector<HTMLElement>('[aria-haspopup="menu"][aria-expanded="true"]');
      const picker = document.querySelector<HTMLElement>('[role="combobox"][aria-expanded="true"]');
      if (cancelScan) cancelScan();
      else if (menu) menu.click();
      else if (picker) picker.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
      else if ([...backHandlers].reverse().some((handler) => handler())) return;
      else if (typeof window.history.state?.idx === 'number' && window.history.state.idx > 0) window.history.back();
      else void App.minimizeApp().catch(() => undefined);
    });
  }
}
