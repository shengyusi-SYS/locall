import { Group, Stack, Text } from '@mantine/core';
import { useTranslation } from 'react-i18next';
import type { ServiceConnection } from '../api/types';
import { formats } from '../i18n';
import { formatBandwidth, formatTraffic, senderLabel } from '../servicePresentation';

function DatagramSummary({ stats }: { stats: NonNullable<ServiceConnection['datagrams']> }) {
  const { t } = useTranslation();
  const packets = stats.sent_packets + stats.received_packets;
  return <Stack gap={4}>
    <Group gap="xs">
      <Text size="sm" fw={500}>{t('stats.udp')}</Text>
      {stats.packets_per_second != null && <Text size="sm" className="mono">{t('stats.pps', { rate: formats.count(stats.packets_per_second) })}</Text>}
    </Group>
    <Group gap="xs" c="dimmed">
      <Text size="xs">{t('stats.sent', { value: formats.count(stats.sent_packets) })}</Text>
      <Text size="xs">{t('stats.received', { value: formats.count(stats.received_packets) })}</Text>
      {packets > 0 && <Text size="xs">{t('stats.fragmented', { percent: (stats.fragmented_packets * 100 / packets).toFixed(1) })}</Text>}
      {stats.payload_limit > 0 && <Text size="xs">{t('stats.limit', { bytes: stats.payload_limit })}</Text>}
      <Text size="xs">{t('stats.dropped', { value: formats.count(stats.local_drops) })}</Text>
      {stats.discarded_frames > 0 && <Text size="xs">{t('stats.discarded', { value: formats.count(stats.discarded_frames) })}</Text>}
      <Text size="xs">{t('stats.timeout', { value: formats.count(stats.reassembly_timeouts) })}</Text>
    </Group>
  </Stack>;
}

export function TransportStats({ connection }: { connection: ServiceConnection }) {
  const { t } = useTranslation();
  const { quality, datagrams } = connection;
  if (!quality && !datagrams) return null;
  return <Stack gap="sm">
    {quality && <Group gap="xs" c="dimmed">
      <Text size="xs">{senderLabel(quality)}</Text>
      {quality.congestion === 'brutal' && quality.pacing_bps != null && quality.pacing_bps > quality.target_mbps * 1e6 &&
        <Text size="xs">{t('stats.compensated', { rate: formatBandwidth(quality.pacing_bps) })}</Text>}
      <Text size="xs">{t('stats.window', { size: formatTraffic(quality.congestion_window_bytes) })}</Text>
      {quality.sent_packets > 0 && <Text size="xs">{t('stats.loss', { percent: (quality.lost_packets * 100 / quality.sent_packets).toFixed(2) })}</Text>}
      {quality.bandwidth_estimate_bps != null && <Text size="xs">{t('stats.bandwidth', { value: formatBandwidth(quality.bandwidth_estimate_bps) })}</Text>}
    </Group>}
    {datagrams && <DatagramSummary stats={datagrams} />}
  </Stack>;
}
