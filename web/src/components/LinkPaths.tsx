import './LinkPaths.css';
import { lazy, Suspense } from 'react';
import { useTranslation } from 'react-i18next';
import { Accordion, Anchor, Button, Group, Stack, Text, Title } from '@mantine/core';
import { notifications } from '@mantine/notifications';
import { useQuery } from '@tanstack/react-query';
import { Link, useNavigate } from 'react-router-dom';
import { api, businessErrorText, read } from '../api/client';
import { nodeQuery } from '../api/queries';
import type { PeerConnection, ServiceConnection } from '../api/types';
import { controlRequestError } from '../deviceNames';
import { formats, t } from '../i18n';
import { monitorUrl, sampleInterval, type ServiceLink } from '../linkMonitor';
import { serviceUrl } from '../serviceCatalog';
import { activeFlows, disabledLabel, entryPresentation, formatLatency, modeLabel, serviceConnectionLabel } from '../servicePresentation';
import { ConnectionMeasurement } from './ConnectionMeasurement';
import type { StationFocus } from './StationList';
import { PathOptions } from './PathOptions';
import { TransportStats } from './TransportStats';
import { ErrorNotice, LoadingRows, ObjectError, useCommand } from './shared';

const LinkTimeline = lazy(() => import('./LinkTimeline'));

export function serviceStatus(service: ServiceLink) {
  const disabled = disabledLabel(service.entry?.service_enabled ?? service.enabled, service.entry?.provider_enabled);
  if (disabled) return disabled;
  if (service.entry && !service.connection?.active_flows) {
    const { issue, usable } = entryPresentation(service.entry, { runtime: 'running' });
    if (!usable && issue && (service.entry.status !== 'listening' || !service.connection)) return issue;
  }
  return service.connection ? serviceConnectionLabel(service.connection) : t('monitor.waiting');
}

function LastAccess({ attempt, name }: { attempt: NonNullable<ServiceConnection['last_attempt']>; name?: string }) {
  const { t } = useTranslation();
  const at = formats.access(attempt.at);
  return <Text size="xs" c={attempt.error ? 'orange' : 'dimmed'}>
    {[name, attempt.error ? t('monitor.accessFailed', { time: at }) : t('stats.last', { time: at }),
      attempt.error && businessErrorText(attempt.error)].filter(Boolean).join(' · ')}
  </Text>;
}

function ControlRequest({ control }: { control?: PeerConnection }) {
  const { t } = useTranslation();
  const attempt = control?.directory_attempt;
  return <>
    {attempt && <Text size="xs" c="dimmed">
      {t('monitor.lastRequest', { time: formats.time(attempt.at), duration: formatLatency(attempt.duration_ms) })}
      {attempt.consecutive_failures > 0 && ' · ' + t('monitor.failedAttempts', { total: attempt.consecutive_failures })}
      {attempt.retry_in_ms != null && ' · ' + (attempt.retry_in_ms > 0
        ? t('monitor.retryAfter', { seconds: Math.ceil(attempt.retry_in_ms / 1000) })
        : t('monitor.retryDue'))}
    </Text>}
    {control?.state !== 'degraded' && <ObjectError error={control?.last_error} />}
  </>;
}

// Service details and the monitor read the same node history and issue actions
// against the live session. A reconnect replaces the path controls, not the page.
export function LinkPaths({ service, peer, control, endpointName, inspect }: {
  peer: string; service?: ServiceLink; control?: PeerConnection; endpointName?: string; inspect?: (focus: StationFocus) => void;
}) {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const node = useQuery(nodeQuery);
  const running = node.data?.runtime === 'running';
  const connection = service?.connection;
  const entry = service?.entry;
  const monitor = !!inspect;
  const details = service && serviceUrl(peer, service.id, service.direction);
  const delayed = !service && control?.state === 'degraded';
  const connect = useCommand((entry_id: string) => read(api.POST('/api/v1/entries/{entry_id}/connect', {
    params: { path: { entry_id } },
  })), () => notifications.show({ message: t('monitor.connected') }));
  const query = { peer_id: peer, service_id: service?.id, direction: service?.direction };
  const history = useQuery({
    queryKey: ['link-history', query], enabled: running, gcTime: 0, staleTime: 0,
    queryFn: () => read(api.GET('/api/v1/links/history', { params: { query } })),
    refetchInterval: activeFlows(connection) ? sampleInterval : 5000,
  });
  if (!running) return null;
  // Opening an entry can establish a path between the node and history snapshots.
  const justConnected = service && connection?.state !== 'connected' && history.dataUpdatedAt >= node.dataUpdatedAt
    && history.data?.open_paths.some((path) => path.selected);
  const status = service ? serviceStatus(service) : delayed ? controlRequestError(control.last_error?.code)
    : control?.directory_ready ? t('monitor.responded') + ' · ' + t('monitor.directory') : t('monitor.noDirectory');
  const retry = entry?.enabled && entry.status === 'listening' && !justConnected && (!connection || connection.state === 'disconnected')
    && (monitor || !entryPresentation(entry, { runtime: 'running' }).action);
  const idle = service ? connection?.idle_released_at : control?.idle_released_at;
  const inspectStation = inspect ?? ((focus: StationFocus) => {
    const url = monitorUrl(peer, service && { direction: service.direction, service_id: service.id });
    navigate(url + '&view=stations', { state: { back: true, focus } });
  });
  const mode = service?.mode && service.mode !== 'auto' ? modeLabel(service.mode) : undefined;
  return <Stack gap="sm" className="link-analysis">
    {monitor && <Group justify="space-between" gap="xs">
      <Title className="row-content" order={2}>{service?.name ?? t('monitor.control')}</Title>
      {details && <Anchor component={Link} to={details} state={{ fromList: true }} size="sm">{service?.direction === 'outgoing' ? t('entry.view') : t('service.view')}</Anchor>}
    </Group>}
    <Stack gap={4}>
      <Group justify="space-between" gap="xs">
        <Text size="sm" c={activeFlows(connection) ? 'teal' : delayed ? 'orange' : 'dimmed'}>
          {justConnected ? t('link.connected') : idle != null ? t('monitor.releasedAt', { time: formats.time(idle) }) : status}
        </Text>
        {retry && <Button variant="light" size="compact-sm" loading={connect.isPending}
          title={t('monitor.serviceOnly')} onClick={() => connect.mutate(entry.id)}>{t('monitor.retry')}</Button>}
      </Group>
      {mode && <Text size="xs" c="dimmed">{service?.direction === 'outgoing' ? t('monitor.restricted', { mode }) : mode}</Text>}
      {connection?.last_attempt && <LastAccess attempt={connection.last_attempt} name={endpointName} />}
      {!service && <ControlRequest control={control} />}
      <ErrorNotice error={connect.error ?? history.error} />
    </Stack>
    {history.isPending ? <LoadingRows /> : history.data && <>
      <PathOptions key={history.data.routing?.session} history={history.data} service={service} inspect={inspectStation}
        egress={service ? connection?.local_egress : control?.local_egress} />
      <Accordion variant="filled" keepMounted={false} defaultValue={monitor ? 'history' : null}>
        <Accordion.Item value="history">
          <Accordion.Control>{t('monitor.history')}</Accordion.Control>
          <Accordion.Panel><Stack gap="sm">
            {connection && <TransportStats connection={connection} />}
            <Suspense fallback={<LoadingRows />}><LinkTimeline history={history.data} /></Suspense>
          </Stack></Accordion.Panel>
        </Accordion.Item>
      </Accordion>
    </>}
    {entry ? <ConnectionMeasurement entry={entry} />
      : service?.direction === 'incoming' && <ConnectionMeasurement service={service.id} peer={peer} connection={connection} />}
  </Stack>;
}
