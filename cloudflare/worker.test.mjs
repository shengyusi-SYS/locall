import { expect, test } from 'bun:test';
import { workerConfig } from '../scripts/cloudflare';
import { keyFromId, lifetime, maxSize, verify } from './pkarr.mjs';

test('a Worker requires an explicit allowlist and a dedicated name', () => {
  const id = 'ab'.repeat(32);
  expect(() => workerConfig('', [id])).toThrow();
  expect(() => workerConfig('locall-example', [])).toThrow();
  expect(() => workerConfig('locall-example', [id, 'short'])).toThrow();
  const { config, secrets } = workerConfig('locall-example', [id.toUpperCase(), id]);
  expect(secrets.RELAY_ALLOWLIST).toBe(id);
  expect(JSON.stringify(config)).not.toContain(id);
  expect(config.name).toBe('locall-example');
  expect(config).not.toHaveProperty('routes');
  expect(config.migrations[0].new_sqlite_classes).toEqual(config.durable_objects.bindings.map(b => b.class_name));
});

test('Pkarr uses the z-base-32 device key and accepts only fresh, signed records', async () => {
  expect(keyFromId('ff'.repeat(32)).name).toEqual('9'.repeat(51) + 'o');
  const keys = await crypto.subtle.generateKey('Ed25519', false, ['sign', 'verify']);
  const key = new Uint8Array(await crypto.subtle.exportKey('raw', keys.publicKey));
  const now = Date.now();
  const seq = BigInt(now) * 1000n;
  const packet = new Uint8Array(72 + 12);
  new DataView(packet.buffer).setBigUint64(64, seq);
  const message = new TextEncoder().encode(`3:seqi${seq}e1:v12:` + '\0'.repeat(12));
  packet.set(new Uint8Array(await crypto.subtle.sign('Ed25519', keys.privateKey, message)));
  expect(await verify(key, packet, now)).toBe(true);
  expect(await verify(key, packet, now + lifetime + 1)).toBe(false);
  expect(await verify(key, packet, now - 300_001)).toBe(false);
  expect(await verify(key, packet.subarray(0, 65), now)).toBe(false);
  expect(await verify(key, new Uint8Array(maxSize + 1), now)).toBe(false);
  packet[72] ^= 1;
  expect(await verify(key, packet, now)).toBe(false);
});
