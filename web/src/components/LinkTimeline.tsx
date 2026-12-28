import { useState } from 'react';
import { useTranslation } from 'react-i18next';
import { LineChart, type LineChartProps } from '@mantine/charts';
import { Button, Group, SegmentedControl, Stack, Text } from '@mantine/core';
import '@mantine/charts/styles.css';
import type { LinkHistory } from '../api/types';
import { formats } from '../i18n';
import { eventText, historyWindow } from '../linkHistory';
import { formatLatency, formatTraffic } from '../servicePresentation';

export default function LinkTimeline({ history }: { history: LinkHistory }) {
  const { t } = useTranslation();
  const [minutes, setMinutes] = useState('5');
  const [expanded, setExpanded] = useState(false);
  const { now } = history;
  const { start, points, events, count, median, p95, sent, lost, loss } = historyWindow(history, Number(minutes));
  const showRates = points.some((point) => point.sent || point.received);
  const changes = events.filter(({ sample }) => sample.change === 'path');
  const common: Omit<LineChartProps, 'series'> = {
    data: points, dataKey: 'at', curveType: 'linear', connectNulls: false, withDots: count < 20,
    strokeWidth: 2, tickLine: 'none', gridAxis: 'y', withXAxis: false, withYAxis: true,
    xAxisProps: { type: 'number', domain: [start, now] },
    yAxisProps: { domain: [0, 'auto'], tickCount: 4, width: showRates ? 80 : 62 },
    referenceLines: changes.map(({ sample }) => ({ x: sample.at, strokeDasharray: '3 4', color: 'gray.5' })),
    tooltipProps: { labelFormatter: (value) => {
      if (typeof value !== 'number') return '';
      const change = events.find(({ sample }) => sample.at === value);
      return change ? formats.time(value) + ' · ' + eventText(change) : formats.time(value);
    } },
  };
  const metric = (label: string, value: number | null) => <div>
    <Text size="xs" c="dimmed">{label}</Text><Text fw={600}>{value == null ? '—' : formatLatency(value)}</Text>
  </div>;
  return <Stack gap="md">
    <Group justify="flex-end" gap="xs">
      <SegmentedControl aria-label={t('monitor.history')} size="xs" value={minutes} onChange={(value) => { setMinutes(value); setExpanded(false); }}
        data={['1', '5', '15'].map((value) => ({ value, label: t('monitor.minutes', { value }) }))} />
    </Group>
    {count ? <>
      <div className="link-metrics">
        {metric(t('monitor.median'), median)}
        {metric(t('monitor.p95'), p95)}
        <div><Text size="xs" c="dimmed">{t('monitor.loss')}</Text>
          <Text fw={600}>{loss == null ? '—' : loss.toFixed(2) + '%'}</Text></div>
      </div>
      <Text size="xs" c="dimmed">{t('monitor.samples', { total: formats.count(count), lost: formats.count(lost), sent: formats.count(sent) })}</Text>
      <div>
        <LineChart {...common} h={126} aria-label={t('stats.rttChart')} series={[{ name: 'rtt', label: t('stats.rtt'), color: 'grape.5' }]}
          yAxisProps={{ ...common.yAxisProps, tickFormatter: (value) => formats.metric(value) + ' ms' }} valueFormatter={formatLatency} />
        {showRates && <LineChart {...common} h={114} mt="sm" aria-label={t('stats.trafficChart')} withLegend
          valueFormatter={(bytes) => formatTraffic(bytes, true)}
          series={[{ name: 'sent', label: t('stats.send'), color: 'blue.6' }, { name: 'received', label: t('stats.receive'), color: 'teal.6' }]} />}
        <Group gap={4} justify="space-between" c="dimmed" mt={6}>
          <Text size="xs">{formats.time(start)}</Text><Text size="xs">{formats.time(now)}</Text>
        </Group>
      </div>
    </> : <Text size="sm" c="dimmed" className="link-no-data">{t('monitor.noSamples')}</Text>}
    {events.length > 0 && <Stack gap={6}>
      <Text size="sm" fw={600}>{t('monitor.events')}</Text>
      {events.slice(0, expanded ? events.length : 4).map((event, index) => <Group key={event.sample.at + '/' + index} gap="sm" align="flex-start" wrap="nowrap">
        <Text size="xs" c="dimmed">{formats.time(event.sample.at)}</Text>
        <Text size="xs" className="row-content" c={event.sample.error_code || event.sample.ended?.endsWith('_timeout') ? 'orange' : undefined}>{eventText(event)}</Text>
      </Group>)}
      {events.length > 4 && <Button size="compact-xs" variant="subtle" mr="auto" onClick={() => setExpanded(!expanded)}>
        {expanded ? t('monitor.less') : t('monitor.allEvents', { total: events.length })}
      </Button>}
    </Stack>}
    {count > 0 && <Text size="xs" c="dimmed">{t('monitor.retention')}</Text>}
  </Stack>;
}
