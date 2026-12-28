import { Fragment, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { Accordion, Progress, Table, Text, UnstyledButton } from '@mantine/core';
import { IconChevronDown, IconChevronRight } from '@tabler/icons-react';
import type { LinkHistory } from '../api/types';
import { formats } from '../i18n';
import { formatElapsed, formatLatency, formatTraffic } from '../servicePresentation';

type Routing = NonNullable<LinkHistory['routing']>;

function TcpDetails({ port }: { port: Routing['ports'][number] }) {
  const { t } = useTranslation();
  const tcp = port.tcp;
  if (!tcp) return null;
  const { socket } = tcp;
  const metrics = [
    [t('monitor.quicLost'), `${formats.count(port.lost_packets)} / ${formats.count(port.sent_packets)}`],
    ['TCP RTT', socket && formatLatency(socket.rtt_ms)],
    [t('monitor.tcpRetransmit'), socket?.retransmitted_bytes != null && formatTraffic(socket.retransmitted_bytes)],
    [t('monitor.tcpWindow'), socket && formatTraffic(socket.congestion_window_bytes)],
    [t('monitor.tcpInFlight'), socket?.in_flight_bytes != null && formatTraffic(socket.in_flight_bytes)],
    [t('monitor.tcpUnsent'), socket?.unsent_bytes != null && formatTraffic(socket.unsent_bytes)],
    [t('monitor.queueDepth'), formats.count(tcp.queued_packets)],
    [t('monitor.writeBlocked'), tcp.blocked_ms ? formatElapsed(tcp.blocked_ms) : '0 ms'],
    [t('monitor.queueDrops'), formats.count(tcp.dropped_packets)],
  ] as const;
  return <Table.Tr><Table.Td colSpan={3} pt={0}>
    <dl className="tcp-metrics">
      {metrics.map(([label, value]) => value && <div key={label}><dt>{label}</dt><dd>{value}</dd></div>)}
    </dl>
  </Table.Td></Table.Tr>;
}

function PortRow({ port, totals, active, select }: {
  port: Routing['ports'][number]; totals: number[]; active: boolean; select?: () => void;
}) {
  const Chevron = active ? IconChevronDown : IconChevronRight;
  const label = <>
    <Text component="span" size="xs" ff="monospace" fw={550}>
      {port.local_port} ⇄ {port.remote_port}
    </Text>
    <Text component="span" display="block" size="xs" c="dimmed">QUIC {formatLatency(port.rtt_ms)}</Text>
  </>;
  return <Table.Tr>
    <Table.Td>
      {select ? <UnstyledButton className="port-select" onClick={select} aria-expanded={active}>
        <div>{label}</div><Chevron size={15} aria-hidden />
      </UnstyledButton> : label}
    </Table.Td>
    {([port.sent_bytes, port.received_bytes]).map((value, i) => <Table.Td key={i} ta="right">
      {formatTraffic(value)}
      {totals.length > 0 && <Progress aria-hidden color={i ? 'teal' : 'blue'} mt={4} size={4} value={totals[i] ? 100 * value / totals[i] : 0} />}
    </Table.Td>)}
  </Table.Tr>;
}

export function PortActivity({ routing }: { routing: Routing }) {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState<string | null>();
  const { ports, parallel, port_retry_in_ms: retry } = routing;
  if (!ports.length || (parallel === 1 && !ports[0].tcp)) return null;
  const current = ports.length > 1 && (expanded === null || ports.some(p => p.id === expanded))
    ? expanded : ports[0].id;
  const totals = ports.length > 1 ? (['sent_bytes', 'received_bytes'] as const)
    .map(key => ports.reduce((sum, port) => sum + port[key], 0)) : [];
  return <Accordion className="link-ports" variant="filled">
    <Accordion.Item value="ports">
      <Accordion.Control>
        {parallel === 1 ? t('monitor.tcpDetails') : t('monitor.portsActive', { active: ports.length, limit: parallel })}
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
              <Table.Th ta="right">{t('monitor.linkSent')}</Table.Th>
              <Table.Th ta="right">{t('monitor.linkReceived')}</Table.Th>
            </Table.Tr>
          </Table.Thead>
          <Table.Tbody>{ports.map(port => <Fragment key={port.id}>
            <PortRow port={port} totals={totals} active={current === port.id}
              select={port.tcp && ports.length > 1 ? () => setExpanded(current === port.id ? null : port.id) : undefined} />
            {current === port.id && <TcpDetails port={port} />}
          </Fragment>)}</Table.Tbody>
        </Table>
      </Accordion.Panel>
    </Accordion.Item>
  </Accordion>;
}
