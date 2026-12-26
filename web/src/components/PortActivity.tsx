import { useTranslation } from 'react-i18next';
import { Accordion, Progress, Table, Text } from '@mantine/core';
import type { LinkHistory } from '../api/types';
import { formats } from '../i18n';
import { formatLatency, formatTraffic } from '../servicePresentation';

export function PortActivity({ routing }: { routing: NonNullable<LinkHistory['routing']> }) {
  const { t } = useTranslation();
  const { ports, parallel, port_retry_in_ms: retry } = routing;
  if (parallel === 1 || !ports.length) return null;
  const columns = [
    { key: 'sent_bytes', label: t('monitor.linkSent'), color: 'blue' },
    { key: 'received_bytes', label: t('monitor.linkReceived'), color: 'teal' },
  ] as const;
  const totals = columns.map(({ key }) => ports.reduce((sum, port) => sum + port[key], 0));
  return <Accordion className="link-ports" variant="filled">
    <Accordion.Item value="ports">
      <Accordion.Control>
        {t('monitor.portsActive', { active: ports.length, limit: parallel })}
        {retry != null && <Text component="span" display="block" size="xs" c="dimmed">
          {retry > 0 ? t('monitor.portRetry') + ' · ' + t('monitor.inSeconds', { seconds: formats.count(Math.ceil(retry / 1000)) })
            : t('monitor.portRetryDue')}
        </Text>}
      </Accordion.Control>
      <Accordion.Panel>
        <Table withRowBorders={false} horizontalSpacing={4} verticalSpacing={6} fz="xs">
          <Table.Thead>
            <Table.Tr c="dimmed">
              <Table.Th>{t('monitor.portPair')}</Table.Th>
              {columns.map(({ key, label }) => <Table.Th key={key} ta="right">{label}</Table.Th>)}
            </Table.Tr>
          </Table.Thead>
          <Table.Tbody>{ports.map((port) => <Table.Tr key={port.id}>
            <Table.Td>
              <Text size="xs" ff="monospace" fw={550} textWrap="nowrap">{port.local_port} ⇄ {port.remote_port}</Text>
              <Text size="xs" c="dimmed">{formatLatency(port.rtt_ms)}</Text>
            </Table.Td>
            {columns.map(({ key, color }, index) => <Table.Td key={key} ta="right">
              {formatTraffic(port[key])}
              <Progress aria-hidden color={color} mt={4} size={4} value={totals[index] ? 100 * port[key] / totals[index] : 0} />
            </Table.Td>)}
          </Table.Tr>)}</Table.Tbody>
        </Table>
      </Accordion.Panel>
    </Accordion.Item>
  </Accordion>;
}
