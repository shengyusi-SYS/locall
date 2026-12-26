import { useTranslation } from 'react-i18next';
import { Group, SimpleGrid, Stack, Text } from '@mantine/core';
import type { ServiceConnection } from '../api/types';
import { formatTraffic } from '../servicePresentation';

export function TrafficSummary({ links }: { links: ServiceConnection[] }) {
  const { t } = useTranslation();
  const traffic = links.map((link) => link.traffic);
  const rates = traffic.flatMap(({ rate }) => rate ? [rate] : []);
  const metrics = [
    { label: t(rates.length ? 'stats.send' : 'stats.totalSent'), color: 'blue', bytes: traffic.reduce((n, t) => n + t.sent_bytes, 0), speed: rates.reduce((n, r) => n + r.sent_bytes_per_second, 0) },
    { label: t(rates.length ? 'stats.receive' : 'stats.totalReceived'), color: 'teal', bytes: traffic.reduce((n, t) => n + t.received_bytes, 0), speed: rates.reduce((n, r) => n + r.received_bytes_per_second, 0) },
  ];
  if (!rates.length && metrics.every(({ bytes }) => !bytes)) return null;

  return <SimpleGrid cols={2} spacing="sm" className="traffic-summary">
    {metrics.map(({ label, color, bytes, speed }) => <Stack gap={2} key={label}>
      <Group gap={6}><span className="metric-dot" style={{ background: `var(--mantine-color-${color}-6)` }} />
        <Text size="xs" c="dimmed">{label}</Text></Group>
      <Text fw={600}>{rates.length ? formatTraffic(speed, true) : formatTraffic(bytes)}</Text>
      {rates.length > 0 && <Text size="xs" c="dimmed">{t('stats.totalTraffic', { traffic: formatTraffic(bytes) })}</Text>}
    </Stack>)}
  </SimpleGrid>;
}
