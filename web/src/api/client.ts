import { messageText, t } from '../i18n';
import type { ParseKeys } from 'i18next';
import createClient from 'openapi-fetch';
import type { paths } from './schema';
import type { BusinessError } from './types';

export class ApiError extends Error {
  readonly status: number;
  readonly detail: BusinessError;
  constructor(status: number, detail: BusinessError) {
    super(detail.message);
    this.status = status;
    this.detail = detail;
  }
}

const errorMessages: Record<string, ParseKeys> = {
  INVALID_ARGUMENT: 'error.invalid',
  AUTH_REQUIRED: 'error.auth',
  MANAGEMENT_FORBIDDEN: 'error.forbidden',
  NOT_FOUND: 'error.notFound',
  INVITE_EXPIRED: 'error.inviteExpired',
  INVITE_USED: 'error.inviteUsed',
  INVITE_NOT_READY: 'error.inviteNotReady',
  PAIRING_ENDED: 'error.ended',
  PAIRING_PENDING: 'error.pending',
  PAIR_REQUIRED: 'error.pair',
  GRANT_REQUIRED: 'error.grant',
  GRANT_STALE: 'error.stale',
  SERVICE_RULE_CHANGED: 'error.rule',
  ENDPOINT_CHANGED: 'error.endpoint',
  PORT_IN_USE: 'error.port',
  RESOURCE_LIMIT: 'error.limit',
  PEER_UNAVAILABLE: 'error.peer',
  LAN_UNAVAILABLE: 'network.lan_unavailable',
  EGRESS_UNAVAILABLE: 'network.egressUnavailable',
  UDP_NO_CANDIDATE: 'error.udpNoCandidate',
  UDP_PROBE_TIMEOUT: 'error.udpProbeTimeout',
  PATH_RETIRED: 'error.pathRetired',
  PATH_PROBE_TIMEOUT: 'error.pathProbeTimeout',
  UDP_LINK_UNAVAILABLE: 'error.udp',
  TCP_LINK_UNAVAILABLE: 'error.tcp',
  RELAY_LINK_UNAVAILABLE: 'error.relay',
  CONNECT_TIMEOUT: 'error.timeout',
  MEASUREMENT_BUSY: 'error.busy',
  LINK_CHECK_BUSY: 'monitor.busy',
  ENTRY_PAUSED: 'error.entryPaused',
  MEASUREMENT_NO_CONNECTION: 'error.noConnection',
  MEASUREMENT_UNSUPPORTED: 'error.measureUpdate',
  MEASUREMENT_PATH_CHANGED: 'error.pathChanged',
  MEASUREMENT_INTERRUPTED: 'error.interrupted',
  MEASUREMENT_TIMEOUT: 'error.measureTimeout',
  MEASUREMENT_EXPIRED: 'error.measureExpired',
  TARGET_UNAVAILABLE: 'error.target',
  CORE_STOPPED: 'error.stopped',
  HOST_UNAVAILABLE: 'error.host',
  IDENTITY_UNAVAILABLE: 'error.identity',
  VERSION_UNSUPPORTED: 'error.version',
  STORAGE_FAILURE: 'error.storage',
  INTERNAL_ERROR: 'error.internal',
  NETWORK_ERROR: 'error.network',
};

export function errorText(error: unknown): string {
  return error instanceof ApiError ? businessErrorText(error.detail) : t('error.generic');
}

export function businessErrorText({ code, message }: BusinessError): string {
  const fallback = errorMessages[code];
  if (!message) return t(fallback ?? 'error.internal');
  // Local validation and native bridge errors may already be translated.
  return messageText(message, fallback && code !== 'INVALID_ARGUMENT' && code !== 'HOST_UNAVAILABLE'
    ? t(fallback) : message);
}

// The cookie is shared across ports. This second half stays on the management
// origin so a forwarded website never receives both through a normal request.
export const bindingKey = 'locall.session-binding';
const sessionHeader = 'X-Locall-Session';
let memoryBinding: string | null = null;

function binding() {
  if (!window.locallHost) {
    try { return window.localStorage.getItem(bindingKey) ?? memoryBinding; } catch { /* Storage disabled */ }
  }
  return memoryBinding;
}

export function storeBinding(value: string | null) {
  memoryBinding = value;
  if (window.locallHost) return;
  try {
    if (value) window.localStorage.setItem(bindingKey, value);
    else window.localStorage.removeItem(bindingKey);
    memoryBinding = null;
  } catch { /* Keep this tab usable without browser storage. */ }
}

export const api = createClient<paths>({
  baseUrl: window.location.origin,
  credentials: 'same-origin',
  redirect: 'error',
  fetch: (request) => window.locallHost?.fetch
    ? window.locallHost.fetch(request)
    : window.fetch(request),
});

api.use({
  onRequest({ request }) {
    const url = new URL(request.url);
    if (url.origin !== window.location.origin || !url.pathname.startsWith('/api/v1/')) {
      throw new Error('Unexpected management URL');
    }
    const proof = binding();
    if (proof) request.headers.set(sessionHeader, proof);
    if (!['GET', 'HEAD'].includes(request.method)) request.headers.set('X-Locall-Request', '1');
  },
  async onResponse({ request, response, schemaPath }) {
    if (response.ok) {
      const proof = response.headers.get(sessionHeader);
      if (proof) storeBinding(proof);
      return;
    }
    let detail: BusinessError = { code: 'INTERNAL_ERROR', message: response.statusText };
    try {
      const body: unknown = await response.clone().json();
      if (body && typeof body === 'object' && 'code' in body && typeof body.code === 'string'
        && 'message' in body && typeof body.message === 'string') {
        detail = { code: body.code, message: body.message };
      }
    } catch { /* The server may be unavailable before it can return JSON. */ }
    if (response.status === 401 && request.headers.get(sessionHeader) === binding()
      && !['/api/v1/session', '/api/v1/session/local'].includes(schemaPath)) {
      storeBinding(null);
      window.dispatchEvent(new Event('locall:session-expired'));
    }
    throw new ApiError(response.status, detail);
  },
  onError() {
    return new ApiError(0, { code: 'NETWORK_ERROR', message: 'Management backend unavailable' });
  },
});

// HTTP failures are raised by middleware, so Query receives the generated success DTO.
export async function read<T>(operation: Promise<{ data?: T }>): Promise<T> {
  return (await operation).data!;
}
