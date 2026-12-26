import { expect, test } from 'bun:test';
import { addWorker, workerOrigin } from '../src/cloudflare';

test('only a clean Worker origin can become a published relay address', () => {
  expect(workerOrigin(' Relay.Example.workers.dev/ ')).toBe('https://relay.example.workers.dev');
  expect(workerOrigin('https://relay.example.org')).toBe('https://relay.example.org');
  for (const address of ['http://relay.example', 'https://a:b@relay.example', 'relay.example/pkarr',
    'relay.example/?token=test', 'relay.example#token', 'localhost', 'invalid name.example']) {
    expect(workerOrigin(address)).toBeNull();
  }
});

test('adding a Worker keeps custom services and private mode, and avoids duplicate URLs', () => {
  const origin = 'https://relay.example';
  const draft = { infrastructure: 'default', relays: 'https://existing.example', discovery: '' };
  const updated = addWorker(draft, origin);
  expect(updated).toEqual({ infrastructure: 'hybrid', relays: draft.relays + '\n' + origin, discovery: origin + '/pkarr' });
  const privateDraft = { ...updated, infrastructure: 'private', relays: updated.relays + '/' };
  expect(addWorker(privateDraft, origin)).toEqual(privateDraft);
});
