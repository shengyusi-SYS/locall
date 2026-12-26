export const deployUrl = 'https://deploy.workers.cloudflare.com/?url=https://github.com/shengyusi-SYS/locall-relay';

export function workerOrigin(input: string) {
  const value = input.trim();
  if (!/^(?:https:\/\/)?[^\s/:@?#\\]+\/?$/i.test(value)) return null;
  try {
    const url = new URL(/^https:/i.test(value) ? value : 'https://' + value);
    return url.hostname.includes('.') && !url.hostname.startsWith('.') ? url.origin : null;
  } catch {
    return null;
  }
}

function append(list: string, address: string) {
  if (list.split('\n').some(item => item.trim().replace(/\/$/, '') === address)) return list;
  return [list.trimEnd(), address].filter(Boolean).join('\n');
}

export function addWorker(current: { infrastructure: string; relays: string; discovery: string }, origin: string) {
  return {
    infrastructure: current.infrastructure === 'private' ? 'private' as const : 'hybrid' as const,
    relays: append(current.relays, origin),
    discovery: append(current.discovery, origin + '/pkarr'),
  };
}
