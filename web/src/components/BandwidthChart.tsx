import { useTranslation } from 'react-i18next';
import { BarsList } from '@mantine/charts';
import { Group, Text } from '@mantine/core';
import '@mantine/charts/styles.css';
import type { components } from '../api/schema';
import { congestionLabels, connectionPathLabel, formatBandwidth, formatLatency } from '../servicePresentation';

type Result = components['schemas']['ServiceMeasurement'];

export default function BandwidthChart({ upload, download, previous }: Pick<Result, 'upload' | 'download'> & { previous?: Result }) {
  const { t } = useTranslation();
  const mixed = upload.path !== download.path || upload.active_paths !== download.active_paths;
  return <BarsList
    role="img"
    aria-label={t('measure.bandwidth', { upload: formatBandwidth(upload.bits_per_second), download: formatBandwidth(download.bits_per_second) })}
    data={[
      { name: 'upload', value: upload.bits_per_second, color: 'blue.6' },
      { name: 'download', value: download.bits_per_second, color: 'teal.6' },
    ]}
    barHeight={8}
    barGap="sm"
    variant="filled"
    valueFormatter={formatBandwidth}
    getBarProps={() => ({ 'aria-hidden': true })}
    classNames={{ barLabel: 'measurement-bandwidth-fill', barValue: 'measurement-bandwidth-value' }}
    styles={{ bar: { display: 'contents' } }}
    renderBar={(point, bar) => {
      const direction = point.name === 'upload' ? 'upload' : 'download';
      const sender = direction === 'upload' ? upload : download;
      return <div className="measurement-bandwidth-row">
        <Text size="xs" c="dimmed">{t(`common.${direction}`)} · {congestionLabels[sender.congestion]}</Text>
        {bar}
        {(mixed || previous || sender.congestion === 'brutal' || sender.loaded_latency_ms != null) && <Group justify="space-between" gap={4} c="dimmed" style={{ gridColumn: '1 / -1' }}>
          {sender.congestion === 'brutal' && <Text size="xs">{t('measure.target', { rate: sender.target_mbps })}</Text>}
          {sender.loaded_latency_ms != null && <Text size="xs">{t('measure.loaded', { value: formatLatency(sender.loaded_latency_ms) })}</Text>}
          {mixed && <Text size="xs">{connectionPathLabel(sender.path, sender.active_paths)}</Text>}
          {previous && <Text size="xs" ml="auto">{t('measure.previous', { value: formatBandwidth(previous[direction].bits_per_second) })}</Text>}
        </Group>}
      </div>;
    }}
  />;
}
