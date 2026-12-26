import type { components } from './api/schema';

type ListeningProgram = components['schemas']['ListeningProgramView'];
type ProgramSelector = components['schemas']['ProgramSelector'];

export interface ProgramOption {
  id: string;
  name: string;
  runtime: string;
  context?: string;
  icon?: string;
  selector: ProgramSelector;
  ports: number[];
}

export function lastPathPart(path?: string | null) {
  return path?.split(/[/\\]/).filter(Boolean).at(-1);
}

export function isSharedRuntime(path: string) {
  return /^(?:bun|node|nodejs|deno|python[\d.]*|java|ruby|php)(?:\.exe)?$/i.test(lastPathPart(path) ?? '');
}

function selectorId(selector: ProgramSelector) {
  return JSON.stringify([selector.executable, selector.directory ?? null, [...new Set(selector.arguments)].sort()]);
}

export function programOptions(programs: ListeningProgram[]): ProgramOption[] {
  const options = new Map<string, ProgramOption>();
  for (const program of programs) {
    const selector = program.selector;
    const args = selector.arguments ?? [];
    const runtime = args.length > 0 || isSharedRuntime(program.executable);
    const directory = selector.directory;
    const id = selectorId(selector);
    const existing = options.get(id);
    if (existing) {
      existing.ports = uniquePorts([...existing.ports, ...program.ports]);
      continue;
    }
    options.set(id, {
      id, selector, runtime: program.name,
      name: lastPathPart(directory) || program.name,
      icon: runtime ? undefined : program.icon ?? undefined,
      context: directory ? relativeToDirectory(args.at(-1), directory) : lastPathPart(args.at(-1)),
      ports: uniquePorts(program.ports),
    });
  }
  return [...options.values()].sort((a, b) => a.name.localeCompare(b.name) || (a.ports[0] ?? 0) - (b.ports[0] ?? 0));
}

function relativeToDirectory(value: string | undefined, directory: string) {
  if (!value) return undefined;
  const normalized = value.replaceAll('\\', '/');
  const root = directory.replaceAll('\\', '/').replace(/\/$/, '') + '/';
  return normalized.startsWith(root) ? normalized.slice(root.length) : lastPathPart(normalized);
}

function uniquePorts(ports: number[]) {
  return [...new Set(ports)].sort((a, b) => a - b);
}

export function matchesProgram(program: ListeningProgram, selector: ProgramSelector) {
  return program.executable === selector.executable
    && (selector.directory == null || program.directory === selector.directory)
    && (selector.arguments ?? []).every((argument) => program.arguments.includes(argument));
}

export function sameSelector(a: ProgramSelector, b: ProgramSelector) {
  return selectorId(a) === selectorId(b);
}

export function filterPrograms(options: ProgramOption[], search: string, port?: number) {
  if (port !== undefined) return options.filter((option) => option.ports.includes(port));
  const query = search.trim().toLocaleLowerCase();
  return !query ? options : options.filter((option) =>
    [option.name, option.runtime, option.context, option.selector.directory, option.selector.executable, ...option.selector.arguments ?? []]
      .some((part) => part?.toLocaleLowerCase().includes(query)));
}

export function matchingPorts(programs: ListeningProgram[], selector: ProgramSelector) {
  return uniquePorts(programs.filter((program) => matchesProgram(program, selector)).flatMap((program) => program.ports));
}
