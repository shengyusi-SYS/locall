import { useTranslation } from 'react-i18next';
import { formats } from '../i18n';
import { lazy, Suspense, useEffect, useState } from 'react';
import { Accordion, Button, Group, Paper, Progress, SegmentedControl, Skeleton, Stack, Text } from '@mantine/core';
import { notifications } from '@mantine/notifications';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { IconGauge } from '@tabler/icons-react';
import { ApiError, api, errorText, read } from '../api/client';
import type { components } from '../api/schema';
import type { Entry, ServiceConnection } from '../api/types';
import { canMeasure, sampleInterval } from '../linkMonitor';
import { connectionPathLabel, formatLatency, interfaceLabel } from '../servicePresentation';
import { ErrorNotice } from './shared';

type Source = { entry: Entry } | { service: string; peer: string; connection?: ServiceConnection };
type Result = components['schemas']['ServiceMeasurement'];
type Mode = Result['mode'];
type Summary = components['schemas']['MeasurementSummary'];
type Phase = components['schemas']['MeasurementPhase'];

const BandwidthChart = lazy(() => import('./BandwidthChart'));
const phases: readonly Phase[] = ['connecting', 'latency', 'upload', 'download'];
const statusKey = (id?: string) => ['service-measurement-status', id];

export function ConnectionMeasurement(source: Source) {
  const { t } = useTranslation();
  const client = useQueryClient();
  const [opened, setOpened] = useState<string | null>(null);
  const [mode, setMode] = useState<Mode>('quick');
  const outgoing = 'entry' in source;
  const connection = outgoing
    ? { peer_id: source.entry.peer_id, service_id: source.entry.service_id, direction: 'outgoing' as const }
    : { peer_id: source.peer, service_id: source.service, direction: 'incoming' as const };
  const unavailable = outgoing ? !canMeasure(source.entry) : source.connection?.state !== 'connected';
  const queryKey = ['service-measurement', connection];
  const { data, error: summaryError, refetch } = useQuery({
    queryKey, staleTime: 0,
    queryFn: () => read(api.GET('/api/v1/measurements', { params: { query: connection } })),
    refetchInterval: ({ state }) => state.data?.active && !state.error ? false : sampleInterval,
  });
  const id = data?.active?.id;
  useEffect(() => { if (id) setOpened('measure'); }, [id]);
  const start = useMutation({
    mutationFn: (mode: Mode) => read(api.POST('/api/v1/measurements', {
      body: outgoing ? { kind: 'entry', entry_id: source.entry.id, mode }
        : { kind: 'shared_service', peer_id: source.peer, service_id: source.service, mode },
    })),
    onSuccess: async (active) => {
      await client.cancelQueries({ queryKey });
      client.setQueryData<Summary>(queryKey, (current) => ({ ...current, active, busy: true }));
    },
    onError: () => { void refetch(); },
  });
  const status = useQuery({
    queryKey: statusKey(id),
    enabled: ({ state }) => Boolean(id) && (!state.data || state.data.state === 'running'),
    queryFn: () => read(api.GET('/api/v1/measurements/{id}', { params: { path: { id: id! } } })),
    refetchInterval: ({ state }) => state.status !== 'error' && state.data?.state === 'running' ? 400 : false,
  });
  const cancel = useMutation({
    mutationFn: (id: string) => api.DELETE('/api/v1/measurements/{id}', { params: { path: { id } } }),
    onSuccess: (_, id) => { void client.invalidateQueries({ queryKey: statusKey(id) }); },
  });
  const run = status.data;
  const expired = status.error instanceof ApiError && status.error.detail.code === 'MEASUREMENT_EXPIRED';
  useEffect(() => {
    if (!expired && (!run || run.state === 'running')) return;
    if (run?.state === 'failed') notifications.show({ color: 'red', message: errorText(new ApiError(0, run.error)) });
    if (run?.state === 'cancelled') notifications.show({ message: t('measure.cancelled') });
    void refetch();
  }, [run, expired, refetch]);

  const cancelling = cancel.isPending || (cancel.isSuccess && cancel.variables === id);
  const phase = run?.state === 'running' ? run.phase : 'connecting';
  const error = summaryError ?? start.error ?? cancel.error ?? (!expired && status.error);
  const latest = data?.latest;
  if (unavailable && !id && !latest && !error && !data?.busy) return null;
  return <Accordion variant="filled" value={opened} onChange={setOpened} keepMounted={false}>
    <Accordion.Item value="measure">
      <Accordion.Control>
        <Group component="span" justify="space-between" gap="xs" pr="xs">
          <Text span size="sm" fw={600}>{t('measure.title')}</Text>
          {!opened && <Text span size="xs" c={error ? 'orange' : 'dimmed'}>
            {error ? errorText(error) : data?.busy ? t('measure.running') : latest && formats.access(latest.started_at)}
          </Text>}
        </Group>
      </Accordion.Control>
      <Accordion.Panel><Stack gap="xs">
        {data && !unavailable && !data.busy && <Group gap="xs" justify="space-between">
          <SegmentedControl size="xs" aria-label={t('measure.mode')} data={[{ value: 'quick', label: t('measure.quick') }, { value: 'sustained', label: t('measure.sustained') }]} value={mode} disabled={start.isPending} onChange={setMode} />
          <Text size="xs" c="dimmed">{mode === 'quick' ? t('measure.quickSize') : t('measure.sustainedSize')}</Text>
        </Group>}
        <Group justify="flex-end" gap="xs">
          {id
            ? <Button variant="subtle" color="gray" size="compact-sm" loading={cancelling}
              onClick={() => cancel.mutate(id)}>{t('measure.cancel')}</Button>
            : data?.busy ? <Text size="xs" c="dimmed" role="status">{t('measure.running')}</Text>
            : data && !unavailable && <Button variant="light" size="compact-sm" leftSection={<IconGauge size={16} />}
              loading={start.isPending} onClick={() => { cancel.reset(); start.mutate(mode); }}>{latest ? t('measure.repeat') : t('measure.start')}</Button>}
        </Group>
        {start.isPending || id ? <Stack gap="xs">
          <Group justify="space-between" gap="xs">
            <Text size="sm" c="dimmed" role="status">{cancelling ? t('measure.cancelling') : t(`measure.${phase}`)}
              {!cancelling && data?.active?.mode === 'sustained' && phase !== 'connecting' && t('measure.sustainedLabel')}</Text>
            {status.isError && <Button variant="subtle" size="compact-sm" onClick={() => void status.refetch()}>{t('measure.refresh')}</Button>}
          </Group>
          <Group gap={4} grow aria-hidden="true">
            {phases.map((step, index) => <Progress key={step} size="xs" value={index <= phases.indexOf(phase) ? 100 : 0}
              animated={step === phase && !cancelling} />)}
          </Group>
        </Stack> : latest && <MeasurementResult result={latest.result} at={latest.started_at} previous={latest.previous ?? undefined} />}
        <ErrorNotice error={error} />
      </Stack></Accordion.Panel>
    </Accordion.Item>
  </Accordion>;
}

function MeasurementResult({ result, previous, at }: { result: Result; previous?: Result; at: number }) {
  const { t } = useTranslation();
  const { upload, download } = result;
  const samePath = upload.path === download.path && upload.active_paths === download.active_paths;
  return <Paper p="md" radius="md" bg="var(--surface-muted)" className="measurement-result">
    <Stack gap="sm">
      <Group justify="space-between" gap="xs">
        <Text size="xs" c="dimmed">{[
          samePath ? connectionPathLabel(upload.path, upload.active_paths) : t('measure.changed'), interfaceLabel(result.local_egress, true),
          result.mode === 'quick' ? t('measure.quick') : t('measure.sustained'), `${Number(((upload.bytes + download.bytes) / 2 ** 20).toFixed(1))}\u00A0MiB`,
        ].filter(Boolean).join(' · ')}</Text>
        <Text size="xs" c="dimmed">{formats.time(at)}</Text>
      </Group>
      <Group justify="space-between" align="baseline" gap="xs">
        <Text size="xs" c="dimmed" flex={1}>{t('measure.delay')}</Text>
        {previous && <Text size="xs" c="dimmed">{t('measure.previous', { value: formatLatency(previous.latency_ms) })}</Text>}
        <Text size="lg" fw={600}>{formatLatency(result.latency_ms)}</Text>
      </Group>
      <Suspense fallback={<Skeleton h={82} radius="sm" />}>
        <BandwidthChart upload={upload} download={download} previous={previous} />
      </Suspense>
    </Stack>
  </Paper>;
}
