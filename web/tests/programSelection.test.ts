import { expect, test } from 'bun:test';
import { filterPrograms, matchingPorts, programOptions, sameSelector } from '../src/programSelection';

test('a development project keeps its own selector when chosen before another project starts', () => {
  const frontend = {
    pid: 100, name: 'bun', executable: '/opt/bun', directory: '/projects/storefront',
    arguments: ['src/server.ts', '--port', '5173'], ports: [5173], icon: 'data:image/png;base64,icon',
    selector: { executable: '/opt/bun', directory: '/projects/storefront', arguments: ['src/server.ts'] },
  };
  const api = {
    ...frontend, pid: 200, directory: '/projects/api',
    arguments: ['src/server.ts', '--port', '3000'], ports: [3000],
    selector: { ...frontend.selector, directory: '/projects/api' },
  };
  const [option] = programOptions([frontend]);
  expect(option.name).toBe('storefront');
  expect(option.icon).toBeUndefined();
  expect(option.selector).toEqual({
    executable: '/opt/bun', directory: '/projects/storefront', arguments: ['src/server.ts'],
  });
  const restarted = { ...frontend, pid: 300, arguments: ['src/server.ts', '--port', '4173'], ports: [4173] };
  expect(matchingPorts([api, restarted], option.selector)).toEqual([4173]);
});

test('reordering or repeating required arguments keeps the same binding and program option', () => {
  const selector = { executable: '/usr/bin/python', directory: '/srv', arguments: ['-m', 'http.server'] };
  const edited = { ...selector, arguments: ['http.server', '-m', '-m'] };
  const server = { ...selector, pid: 10, name: 'python', selector, ports: [8080], arguments: [...selector.arguments, '8080'] };
  expect(matchingPorts([server], edited)).toEqual([8080]);
  expect(sameSelector(selector, edited)).toBe(true);
  const options = programOptions([server, { ...server, pid: 11, selector: edited, ports: [8081] }]);
  expect(options).toMatchObject([{ ports: [8080, 8081], context: 'http.server' }]);
  expect(edited.arguments).toEqual(['http.server', '-m', '-m']);

  expect(sameSelector(selector, { ...selector, arguments: [] })).toBe(false);
  expect(sameSelector(selector, { ...selector, arguments: server.arguments })).toBe(false);
  expect(sameSelector(selector, { ...selector, directory: null })).toBe(false);
  expect(sameSelector(selector, { ...selector, executable: '/opt/python' })).toBe(false);
});

test('ordinary executables keep file matching and one project groups identical listening processes', () => {
  const server = { pid: 10, name: 'server', executable: '/opt/server', directory: '/srv', arguments: ['--verbose'], ports: [8080],
    icon: 'data:image/png;base64,icon', selector: { executable: '/opt/server', directory: null, arguments: [] } };
  const [option] = programOptions([server, { ...server, pid: 11, directory: '/tmp', ports: [8000] }]);
  expect(option.selector).toEqual({ executable: '/opt/server', directory: null, arguments: [] });
  expect(option.ports).toEqual([8000, 8080]);
  expect(option.icon).toBe(server.icon);
});

test('a link or an exact port only suggests listeners on that port, while project search accepts paths', () => {
  const server = {
    pid: 10, name: 'node', executable: '/opt/node', directory: '/projects/StoreFront',
    arguments: ['src/run.js'], ports: [5173], selector: { executable: '/opt/node', directory: '/projects/StoreFront', arguments: ['src/run.js'] },
  };
  const options = programOptions([server, { ...server, pid: 11, directory: '/projects/api', ports: [51730],
    selector: { ...server.selector, directory: '/projects/api' } }]);
  expect(filterPrograms(options, 'http://localhost:5173/abc', 5173).map((item) => item.name)).toEqual(['StoreFront']);
  expect(filterPrograms(options, '5173', 5173)).toHaveLength(1);
  expect(filterPrograms(options, 'storefront')).toHaveLength(1);
  expect(filterPrograms(options, 'src/run.js')).toHaveLength(2);
  expect(filterPrograms(options, '/opt/node')).toHaveLength(2);
});
