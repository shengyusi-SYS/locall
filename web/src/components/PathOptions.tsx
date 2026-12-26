import { useState } from 'react';
import { useTranslation } from 'react-i18next';
import { Accordion, Anchor, Button, Group, Stack, Text } from '@mantine/core';
import { notifications } from '@mantine/notifications';
import { useMutation, useQueryClient } from '@tanstack/react-query';
import { IconArrowRight } from '@tabler/icons-react';
import { api, ApiError, read } from '../api/client';
import { nodeQuery } from '../api/queries';
import type { LinkHistory, LocalEgress, OpenPath, PathAction, PathProbe, PathTarget } from '../api/types';
import { formats } from '../i18n';
import { pathChoices, type ServiceLink } from '../linkMonitor';
import { connectionPathLabel, egressFallback, formatLatency, interfaceLabel } from '../servicePresentation';
import { PathButtons, StrategyMenu, TryPathMenu } from './PathActions';
import { PortActivity } from './PortActivity';
import type { StationFocus } from './StationList';
import { TcpAttempt } from './TcpAttempt';
import { TrafficSummary } from './TrafficSummary';
import { ErrorNotice, ObjectError } from './shared';

type Inspect = (focus: StationFocus) => void;

function pathName(route: PathTarget) {
  const detail = route.relay_host ?? (route.ip_version && 'IPv' + route.ip_version);
  return [connectionPathLabel(route.path), detail].filter(Boolean).join(' · ');
}

function RouteName({ path, inspect, numbered }: { path: OpenPath; inspect: Inspect; numbered: boolean }) {
  const { t } = useTranslation();
  const { route, selected } = path;
  const host = route.relay_host;
  return <Group gap={6} align="baseline">
    <Text size={selected ? 'lg' : 'sm'} fw={selected ? 650 : 550}>{connectionPathLabel(route.path)}</Text>
    {route.ip_version && <Text size="sm" c="dimmed">{'IPv' + route.ip_version}</Text>}
    {host && <Anchor component="button" size="sm" className="link-host" title={t('monitor.inspectRelays')}
      onClick={() => inspect({ group: 'relays', host })}>{host} <IconArrowRight size={14} aria-hidden /></Anchor>}
    {numbered && <Text size="xs" c="dimmed">{path.udp_client_port ? ':' + path.udp_client_port : '#' + path.id}</Text>}
  </Group>;
}

type Sample = PathProbe & { at: number };

export function PathOptions({ history, service, inspect, egress }: {
  history: LinkHistory; service?: ServiceLink; inspect: Inspect; egress?: LocalEgress | null;
}) {
  const { t } = useTranslation();
  const { routing, open_paths: paths } = history;
  const preference = routing?.preference;
  const pin = preference?.pinned;
  const temporary = preference?.temporary;
  const fallback = routing?.fallback;
  const current = paths.find((p) => p.selected);
  const choices = pathChoices(history, service);
  const [samples, setSamples] = useState<Record<string, Sample>>({});
  const client = useQueryClient();
  const command = useMutation({
    mutationFn: (body: PathAction) => read(api.POST('/api/v1/links/paths/{session}', {
      params: { path: { session: routing!.session } }, body,
    })),
    onSettled: () => Promise.all([
      client.invalidateQueries({ queryKey: ['link-history'] }),
      client.invalidateQueries({ queryKey: nodeQuery.queryKey }),
    ]),
  });
  const pending = command.isPending ? command.variables : undefined;
  function run(action: PathAction) {
    if (!routing) return;
    if (action.action === 'optimize') setSamples({});
    if ('path_id' in action && samples[action.path_id]) {
      const next = { ...samples };
      delete next[action.path_id];
      setSamples(next);
    }
    command.mutate(action, { onSuccess: ({ probes, waiting_for_traffic, selected }) => {
      if (action.action === 'optimize' && !waiting_for_traffic && selected && selected === current?.id) {
        notifications.show({ message: t('monitor.unchanged') });
      }
      if (waiting_for_traffic) notifications.show({ message: t('monitor.waitForTraffic') });
      if (!probes.length) return;
      const at = Date.now();
      setSamples((previous) => {
        const next: Record<string, Sample> = {};
        for (const p of paths) if (previous[p.id]) next[p.id] = previous[p.id];
        for (const p of probes) next[p.path_id] = { ...p, at };
        return next;
      });
    } });
  }
  function buttons(path: OpenPath) {
    return routing && path.selectable && <PathButtons path={path} run={run} pending={pending}
      canPin={routing.mode !== 'tcp'} pinned={preference?.pinned_id === path.id && !temporary} />;
  }
  function latency(path: OpenPath) {
    const sample = samples[path.id];
    return <div className="link-rtt">
      {path.selected && <Text size="xs" c="dimmed">{t('stats.rtt')}</Text>}
      <Text size={path.selected ? 'lg' : 'sm'} fw={path.selected ? 650 : 500}>{formatLatency(path.route.rtt_ms)}</Text>
      {sample?.rtt_ms != null && <Text size="xs" c="var(--accent)" title={formats.time(sample.at)} aria-live="polite">
        {t('monitor.probed', { delay: formatLatency(sample.rtt_ms) })}
      </Text>}
      <ObjectError error={sample?.error} />
    </div>;
  }
  function name(path: OpenPath) {
    const numbered = paths.some((p) => p.id !== path.id && pathName(p.route) === pathName(path.route));
    return <RouteName path={path} inspect={inspect} numbered={numbered} />;
  }
  const reason = routing?.decision_reason;
  const status = [
    fallback && reason !== 'fallback' && t('monitor.fallback'),
    reason && reason !== 'direct' && reason !== 'relay' && t(`monitor.${reason}`),
  ].filter(Boolean).join(' · ');
  const network = interfaceLabel(egress, true);
  const notice = egressFallback(egress);
  const manual = !!(pin || temporary);
  const compare = routing && (routing.mode === 'auto' || paths.filter((p) => p.selectable).length > 1);
  const showTcp = !service || !['relay', 'udp'].includes(routing?.mode ?? service.mode ?? 'auto');
  const attempted = command.error instanceof ApiError && command.error.detail.code === history.tcp_attempt?.error?.code;
  return <>
    {current && <div className="link-current">
      <div className="link-current-path">
        {name(current)}
        {network && <Text size="xs" c="dimmed">{network}</Text>}
        {status && <Text size="xs" c={fallback ? 'orange' : 'var(--accent)'}>{status}</Text>}
      </div>
      {latency(current)}
      {notice && <Text size="xs" c="orange" className="route-note">{notice}</Text>}
      {service?.connection && <TrafficSummary links={[service.connection]} />}
      {routing && <PortActivity routing={routing} />}
    </div>}
    {!current && service?.connection && <TrafficSummary links={[service.connection]} />}
    {routing && (manual || compare) && <Stack gap={4}>
      <Group gap="xs" justify="space-between" className="path-toolbar">
        {routing.mode === 'auto' && <StrategyMenu value={routing.preference.strategy} pending={pending} run={run} />}
        <Button size="sm" variant="light" disabled={!!pending} loading={pending?.action === (manual ? 'auto' : 'optimize')}
          onClick={() => run({ action: manual ? 'auto' : 'optimize' })}>
          {manual ? t('monitor.auto') : t('monitor.optimize')}
        </Button>
      </Group>
      {pin && (temporary || fallback || !current) && <Text size="xs" c={temporary ? 'dimmed' : 'orange'}>
        {temporary ? t('monitor.savedPin', { path: pathName(pin) }) : t('monitor.waitingFor', { path: pathName(pin) })}
      </Text>}
    </Stack>}
    {!attempted && <ErrorNotice error={command.error} />}
    <Accordion variant="filled" keepMounted={false} defaultValue={service && current ? null : 'paths'}>
      <Accordion.Item value="paths">
        <Accordion.Control>{service ? t('monitor.alternatives') : t('monitor.details')}</Accordion.Control>
        <Accordion.Panel>
          <Stack gap="sm">
            {routing && <Group gap="xs" justify="space-between">
              <Text size="xs" c="dimmed" className="row-content">{t('monitor.probeOnly')}</Text>
              <TryPathMenu mode={routing.mode} freshPort={current?.route.path === 'direct'} pending={pending} run={run} />
            </Group>}
            {current?.selectable && routing && <Group justify="space-between" gap="xs">
              <Text size="sm" fw={500}>{t('monitor.selected')} · {pathName(current.route)}</Text>
              {buttons(current)}
            </Group>}
            {choices.map(({ kind, paths, state }) => {
              if (paths.length && state !== 'excluded') return paths.filter((p) => !p.selected).map((path) =>
                <div className="link-option" key={path.id} role="group" aria-label={pathName(path.route)}>
                  <div>
                    {name(path)}
                    <Text size="xs" c="dimmed">{t(path.selectable || !routing ? 'monitor.available' : 'monitor.excluded')}</Text>
                  </div>
                  {latency(path)}
                  {buttons(path)}
                </div>);
              return <Group gap="xs" justify="space-between" key={kind}>
                <Text size="sm" fw={500}>{connectionPathLabel(kind)}</Text>
                <Text size="xs" c="dimmed">{t(`monitor.${state}`)}</Text>
              </Group>;
            })}
            {showTcp && <TcpAttempt history={history} />}
          </Stack>
        </Accordion.Panel>
      </Accordion.Item>
    </Accordion>
  </>;
}
