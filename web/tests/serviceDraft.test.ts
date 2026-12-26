import { setLanguage } from '../src/i18n';
import { beforeAll, expect, test } from 'bun:test';
import type { InstalledAdapter, Service } from '../src/api/types';
import { parseServiceInput, serviceDraft, serviceTarget } from '../src/serviceDraft';

beforeAll(() => setLanguage('zh-CN'));

const saved: Service = {
  id: 'id', name: 'Web', kind: 'port', link_mode: 'auto', parallel: 1, target_generation: 5, rule_revision: 7,
  endpoints: [{ id: '1', protocol: 'tcp', target: '[::1]:5173', web_url: 'http://localhost:5173/app', state: 'ready' }],
};

test('accepts ports and loopback hosts, preserving a web link and its path', () => {
  expect(parseServiceInput(' 5173 ')).toMatchObject({ target: '127.0.0.1:5173', web_url: '', port: 5173 });
  expect(parseServiceInput('localhost:65535')?.target).toBe('127.0.0.1:65535');
  expect(parseServiceInput('[::1]:1')?.target).toBe('[::1]:1');
  expect(parseServiceInput('https://localhost/docs?q=1#page')).toEqual({
    target: '127.0.0.1:443', port: 443, ipv6: '[::1]:443', protocol: 'tcp', web_url: 'https://localhost/docs?q=1#page',
  });
  expect(parseServiceInput('http://127.0.0.2')?.port).toBe(80);
});

test('rejects non-local hosts, malformed URLs and out-of-range ports', () => {
  for (const input of ['', '0', '65536', '1.5', 'http://localhost:0', 'remote.example:8080',
    'https://10.0.0.1:5173', 'https://localhost.example:5173', 'http://[::]:8000', 'ftp://localhost:8080']) {
    expect(parseServiceInput(input)).toBeNull();
  }
});

test('updating web metadata preserves the IPv6 address and carries the rule revision', () => {
  const draft = serviceDraft(saved);
  draft.name = 'New name';
  draft.endpoints[0].address = 'http://localhost:5173/docs';
  const target = serviceTarget(draft, saved);
  expect(target.update).toEqual({ name: 'New name', rule: target.rule, expected_rule_revision: 7 });
  expect(target.rule).toMatchObject({ kind: 'port', endpoint: { id: '1', target: '[::1]:5173' } });
});

test('normalizing a saved link does not turn a link-mode edit into a rule edit', () => {
  const service = { ...saved, endpoints: [{ ...saved.endpoints[0], web_url: 'http://localhost:5173' }] };
  const draft = serviceDraft(service);
  draft.linkMode = 'udp';
  expect(serviceTarget(draft, service).update).toEqual({ link_mode: 'udp' });
  draft.linkMode = 'auto';
  draft.parallel = 4;
  expect(serviceTarget(draft, service).update).toEqual({ parallel: 4 });
  draft.parallel = 1;
  expect(serviceTarget(draft, service).update).toEqual({});
  draft.name = ' New name ';
  expect(serviceTarget(draft, service).update).toEqual({ name: 'New name' });
});

test('one-port custom services retain their rule and endpoint identity after a port change', () => {
  const service = { ...saved, kind: 'service' as const };
  const draft = serviceDraft(service);
  draft.endpoints[0].address = '8080';
  const target = serviceTarget(draft, service, undefined, { '127.0.0.1:8080': ['udp'] });
  expect(target.rule).toMatchObject({ kind: 'service', endpoints: [{ id: '1', target: '127.0.0.1:8080', protocol: 'tcp' }] });
  const mixed = serviceTarget(draft, service, undefined, { '127.0.0.1:8080': ['udp'], '[::1]:8080': ['tcp'] });
  expect(mixed.endpoints[0]).toMatchObject({ id: '1', target: '[::1]:8080', protocol: 'tcp' });
});

test('new services get a name and automatic link mode without requiring a separate kind choice', () => {
  const draft = serviceDraft();
  expect(draft.linkMode).toBe('auto');
  draft.endpoints[0].address = '8080';
  expect(serviceTarget(draft)).toMatchObject({ defaultName: '端口 8080', rule: { kind: 'service', endpoints: [{ protocol: 'tcp' }] } });
  draft.endpoints.push({ ...draft.endpoints[0], address: '8081' });
  expect(serviceTarget(draft).defaultName).toBe('端口 8080、8081');
});

test('a selector change includes the saved web link for the new program', () => {
  const service = { ...saved, kind: 'program' as const, program: { executable: '/usr/bin/node', directory: '/tmp/app' } };
  const draft = serviceDraft(service);
  const target = serviceTarget(draft, service);
  expect(target).toMatchObject({ defaultName: 'app' });
  expect(target.update).toEqual({});
  draft.programWebUrl = '';
  expect(serviceTarget(draft, service).update.rule).toMatchObject({ kind: 'program', web_url: '' });
  draft.programWebUrl = 'http://localhost:5173/app';
  draft.arguments = ['main.js'];
  expect(serviceTarget(draft, service)).toMatchObject({ update: { rule: { web_url: 'http://localhost:5173/app' } } });
});

test('new addresses follow the provider listener unless the protocol is explicit', () => {
  const draft = serviceDraft();
  const choose = (input: string) => {
    draft.endpoints[0].address = input;
    return serviceTarget(draft, undefined, undefined, {
      '127.0.0.1:1234': ['udp'], '127.0.0.1:8080': ['tcp'], '[::1]:8080': ['udp'],
    }).endpoints[0].protocol;
  };
  expect(choose('1234')).toBe('udp');
  expect(choose('localhost:8080')).toBeUndefined();
  expect(choose('127.0.0.1:8080')).toBe('tcp');
  expect(choose('[::1]:8080')).toBe('udp');
  expect(choose('https://localhost:8080')).toBe('tcp');
  expect(choose('udp://8080')).toBe('udp');
  expect(choose('tcp://127.0.0.1:1234')).toBe('tcp');
});

test('TCP and UDP can use the same port and only TCP accepts a web link', () => {
  const draft = serviceDraft(saved);
  expect(parseServiceInput('udp://http://localhost:5173')).toBeNull();
  draft.kind = 'service';
  draft.endpoints.push({ ...draft.endpoints[0], address: '5173', protocol: 'udp', id: undefined });
  const target = serviceTarget(draft);
  expect(target.defaultName).toBe('TCP 5173、UDP 5173');
  expect(target.rule).toMatchObject({ endpoints: [
    { protocol: 'tcp', target: '127.0.0.1:5173' }, { protocol: 'udp', target: '127.0.0.1:5173', web_url: '' },
  ] });
});

test('app edits bind one revision and omit the derived ports', () => {
  const adapter: InstalledAdapter = {
    id: 'synth', name: 'Synth', version: '1.0.0', digest: 'first', base_port: 57110,
    provider_script: true, client_script: false, builtin: false, services: [],
    channels: [{ key: 'osc', protocol: 'udp', name: 'OSC' }],
  };
  const service: Service = {
    ...saved, kind: 'service', adapter: { digest: 'first', base_port: 57110 },
    endpoints: [{ id: '1', protocol: 'udp', channel: 'osc', target: '127.0.0.1:57110', state: 'ready' }],
  };
  const draft = serviceDraft(service);
  draft.linkMode = 'tcp';
  expect(serviceTarget(draft, service, { adapter, port: 57110 }).update).toEqual({ link_mode: 'tcp' });
  const next = serviceTarget(draft, service, { adapter: { ...adapter, digest: 'second' }, port: 57110 });
  expect(next.rule).toEqual({ kind: 'service', adapter: { digest: 'second', base_port: 57110 }, endpoints: [] });
  expect(next.update.expected_rule_revision).toBe(7);
});
