import { t } from './i18n';
// The Capacitor host supplies this small system-only adapter.
// No business operation or Rust identity crosses this bridge.
interface HostCapabilities {
  openUrl?: (url: string) => Promise<void>;
  shareText?: (text: string, title?: string) => Promise<void>;
  scanQr?: () => Promise<string | null>;
  readQrImage?: () => Promise<string | null>;
  readNfc?: () => Promise<string | null>;
  getPendingInvitations?: () => Promise<string[]>;
  acknowledgeInvitation?: (text: string) => Promise<void>;
  onInvitation?: (listener: (text: string) => void) => (() => void);
  onBackButton?: (handler: () => boolean) => (() => void);
  fetch?: typeof fetch;
  setupToken?: string;
  openSettings?: () => Promise<void>;
}

export class CapabilityError extends Error {}

export function isCapabilityCancellation(error: unknown): boolean {
  if (!error || typeof error !== 'object') return false;
  return ('name' in error && error.name === 'AbortError')
    || ('message' in error && typeof error.message === 'string' && /cancel/i.test(error.message));
}

declare global {
  interface Window { locallHost?: HostCapabilities }
}

export const capabilities = {
  get canShare() { return Boolean(window.locallHost?.shareText || navigator.share); },
  get camera() { return Boolean(window.locallHost?.scanQr || navigator.mediaDevices?.getUserMedia); },
  get image() { return Boolean(window.locallHost?.readQrImage || typeof File !== 'undefined'); },
  get nfc() { return Boolean(window.locallHost?.readNfc); },
  async readQrImage(file?: File): Promise<string | null> {
    if (!file) return window.locallHost?.readQrImage?.() ?? null;
    const { default: QrScanner } = await import('qr-scanner');
    try { return (await QrScanner.scanImage(file, { returnDetailedScanResult: true })).data; }
    catch { throw new CapabilityError(t('native.unrecognized')); }
  },
  async openUrl(url: string) {
    if (window.locallHost?.openUrl) return window.locallHost.openUrl(url);
    window.open(url, '_blank', 'noopener,noreferrer');
  },
  async share(text: string) {
    try {
      if (window.locallHost?.shareText) return await window.locallHost.shareText(text);
      if (navigator.share) return await navigator.share({ title: t('native.title'), text });
      throw new Error('Sharing is unavailable');
    } catch (error) { if (!isCapabilityCancellation(error)) throw error; }
  },
  async exportText(text: string, filename: string, title: string) {
    if (window.locallHost?.shareText) {
      try { await window.locallHost.shareText(text, title); }
      catch (error) { if (!isCapabilityCancellation(error)) throw error; }
      return;
    }
    const url = URL.createObjectURL(new Blob([text], { type: 'application/json' }));
    const link = document.createElement('a');
    link.href = url;
    link.download = filename;
    document.body.append(link);
    link.click();
    link.remove();
    window.setTimeout(() => URL.revokeObjectURL(url), 1000);
  },
};
