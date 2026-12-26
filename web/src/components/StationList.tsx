import { useState } from 'react';
import { useTranslation } from 'react-i18next';
import { Accordion, Anchor, Button, Checkbox, Group, SegmentedControl, Stack, Text } from '@mantine/core';
import { useMutation, useQuery } from '@tanstack/react-query';
import { Link, useLocation } from 'react-router-dom';
import { entriesQuery, servicesQuery } from '../api/queries';
import { api, read } from '../api/client';
import type { LinkReport, NodeView, Station, StationResult } from '../api/types';
import type { DeviceOption } from '../serviceCatalog';
import { formats, t } from '../i18n';
import { monitorUrl, stationGroup, stationIssue } from '../linkMonitor';
import { formatLatency } from '../servicePresentation';
import { ErrorNotice } from './shared';

export function outcome(status: Station['status'], result?: StationResult | null) {
  const http = result?.status === status && result.http_status;
  return t(`stations.status_${status}`) + (http ? ' · HTTP ' + http : '');
}

function recordLabel(result: StationResult) {
  if (result.local_record == null) return '';
  return result.local_record ? t('monitor.localRecord') : t('monitor.remoteRecord');
}

function resultLabel(result: StationResult) {
  return [formats.dateTime(result.at), recordLabel(result), outcome(result.status, result),
    formatLatency(result.elapsed_ms)].filter(Boolean).join(' · ');
}

type Relay = LinkReport['relays'][number];

function RelayCheck({ host }: { host: string }) {
  const { t } = useTranslation();
  const check = useMutation({
    mutationFn: () => read(api.POST('/api/v1/links/relays/{host}/probe', { params: { path: { host } } })),
  });
  const result = check.data;
  return <Group gap="sm" className="path-buttons">
    <Button size="compact-sm" variant="light" loading={check.isPending}
      onClick={() => check.mutate()}>{t('monitor.probeRelay')}</Button>
    {result && <Text size="sm" aria-live="polite" c={result.rtt_ms == null ? 'orange' : 'var(--accent)'}>
      {result.rtt_ms != null ? t('monitor.relayDelay', { delay: formatLatency(result.rtt_ms) }) : outcome(result.status)}
    </Text>}
    <ErrorNotice error={check.error} />
  </Group>;
}

type RelayLink = { host: string; control: boolean; url: string; label: string };

function useRelayLinks(node: NodeView, devices: DeviceOption[]) {
  const services = node.service_connections.flatMap((service) => service.path === 'relay' && service.quality?.relay_host
    ? [{ service, host: service.quality.relay_host }] : []);
  const entries = useQuery({ ...entriesQuery, enabled: services.some(({ service }) => service.direction === 'outgoing') });
  const provided = useQuery({ ...servicesQuery, enabled: services.some(({ service }) => service.direction === 'incoming') });
  const device = (peer: string) => devices.find((d) => d.value === peer)?.label ?? peer.slice(0, 8);
  const links: RelayLink[] = [];
  for (const { control, peer_id } of node.connections ?? []) {
    if (control?.relay_host) links.push({ host: control.relay_host, control: true, url: monitorUrl(peer_id),
      label: device(peer_id) + ' · ' + t('monitor.control') });
  }
  for (const { service, host } of services) {
    const { peer_id, direction, service_id } = service;
    const name = direction === 'incoming' ? provided.data?.find((s) => s.id === service_id)?.name
      : entries.data?.find((e) => e.peer_id === peer_id && e.service_id === service_id)?.service_name;
    links.push({ host, control: false, url: monitorUrl(peer_id, service),
      label: [device(peer_id), t(`monitor.${direction}`), name || service_id.slice(0, 8)].join(' · ') });
  }
  return links;
}

function relayUsage(row: Station, links: RelayLink[], relay?: Relay) {
  return [
    relay && relay.health !== 'candidate' && relay.health !== row.status && t(`monitor.relay_${relay.health}`),
    links.some((l) => l.control) ? t('stations.controlNow') : row.control_at != null && t('stations.controlUsed'),
    links.some((l) => !l.control) ? t('stations.serviceNow') : row.service_at != null && t('stations.serviceUsed'),
  ].filter(Boolean).join(' · ');
}

type RowProps = { row: Station; relay?: Relay; links: RelayLink[]; now: number };

function StationDetail({ row, relay, links, now }: RowProps) {
  const { t } = useTranslation();
  const { state } = useLocation();
  const remaining = row.next_at == null ? null : Math.ceil((row.next_at - now) / 1000);
  return <Stack gap="xs">
    {relay && <RelayCheck host={relay.host} />}
    {!!links.length && <Group gap="sm">
      <Text size="xs" c="dimmed">{t('monitor.selected')}</Text>
      {links.map(({ url, label }) => <Anchor key={url} component={Link} replace state={state} to={url} size="sm">{label}</Anchor>)}
    </Group>}
    <Group gap="md" className="station-totals">
      {(['attempts', 'successes', 'failures', 'cancelled', 'in_flight'] as const).map((key) => <div key={key}>
        <Text size="xs" c="dimmed">{t(`stations.${key}`)}</Text>
        <Text size="sm" fw={600}>{formats.count(row[key])}</Text>
      </div>)}
    </Group>
    <dl className="link-diagnostics">
      {row.last_attempt_at != null && <><dt>{t('stations.lastAttempt')}</dt><dd>{formats.dateTime(row.last_attempt_at)}</dd></>}
      {row.last_result && <><dt>{t('stations.lastResult')}</dt><dd>{resultLabel(row.last_result)}</dd></>}
      {row.last_success_at != null && row.last_success_at !== row.last_result?.at &&
        <><dt>{t('stations.lastSuccess')}</dt><dd>{formats.dateTime(row.last_success_at)}</dd></>}
      {row.last_failure && row.last_failure.at !== row.last_result?.at &&
        <><dt>{t('stations.lastFailure')}</dt><dd>{resultLabel(row.last_failure)}</dd></>}
      {remaining != null && <><dt>{t('stations.next')}</dt>
        <dd>{remaining > 0 ? t('monitor.inSeconds', { seconds: formats.count(remaining) }) : t('monitor.retryDue')}</dd></>}
      {relay?.latency_ms != null && <><dt>{t('stations.probeRtt')}</dt><dd>{formatLatency(relay.latency_ms)}</dd></>}
      {row.kind === 'relay' && <>
        <dt>{t('stations.controlAt')}</dt><dd>{row.control_at == null ? t('stations.neverSelected') : formats.dateTime(row.control_at)}</dd>
        <dt>{t('stations.serviceAt')}</dt><dd>{row.service_at == null ? t('stations.neverSelected') : formats.dateTime(row.service_at)}</dd>
      </>}
    </dl>
  </Stack>;
}

function StationRow(props: RowProps) {
  const { row, relay, links } = props;
  const { t } = useTranslation();
  const label = row.kind === 'relay' && row.status === 'success' ? t('stations.handshake') : outcome(row.status, row.last_result);
  const status = row.in_flight ? t('stations.running') : label;
  const color = row.in_flight ? 'blue' : stationIssue(row.status) ? 'orange' : row.status === 'success' ? 'teal' : 'dimmed';
  const usage = row.kind === 'relay' ? relayUsage(row, links, relay) : row.last_result && recordLabel(row.last_result);
  return <Accordion.Item value={row.kind + '/' + row.host}>
    <Accordion.Control>
      <span className="station-columns">
        <span className="station-name">
          <Text span size="sm" fw={600}>{row.host}</Text>
          <Text span size="xs" c="dimmed">{t(`stations.kind_${row.kind}`)} · {t(`stations.origin_${row.origin}`)}</Text>
        </span>
        <span className="station-status">
          <Text span size="sm" fw={500} c={color}>{status}
            {row.in_flight > 0 && row.last_result && <Text span size="xs" c={stationIssue(row.last_result.status) ? 'orange' : 'dimmed'}>
              {' · ' + t('stations.lastResult') + ' ' + outcome(row.last_result.status, row.last_result)}
            </Text>}
          </Text>
          {usage && <Text span size="xs" c="dimmed">{usage}</Text>}
        </span>
        <span className="station-counters">
          <Text span size="sm">
            <span className="station-mobile">{t('stations.ratio')} </span>{formats.count(row.successes)} / {formats.count(row.attempts)}
          </Text>
          <Text span size="sm">{row.last_result ? formatLatency(row.last_result.elapsed_ms) : '—'}</Text>
          <Text span size="sm" c="dimmed">{row.status_at == null ? '—' : formats.time(row.status_at)}</Text>
        </span>
      </span>
    </Accordion.Control>
    <Accordion.Panel><StationDetail {...props} /></Accordion.Panel>
  </Accordion.Item>;
}

export type StationFocus = { group: 'relays' | 'discovery'; host?: string };

export function StationList({ report, node, devices, focus }: {
  report: LinkReport; node: NodeView; devices: DeviceOption[]; focus?: StationFocus;
}) {
  const { t } = useTranslation();
  const links = useRelayLinks(node, devices);
  const [group, setGroup] = useState<string>(focus?.group ?? 'all');
  const [issues, setIssues] = useState(false);
  const rows = report.stations.filter((row) => group === 'all' || stationGroup(row.kind) === group);
  if (focus?.host) rows.sort((a, b) => Number(b.kind === 'relay' && b.host === focus.host) - Number(a.kind === 'relay' && a.host === focus.host));
  const relays = new Map(report.relays.map((r) => [r.host, r]));
  const problems = rows.filter((row) => stationIssue(row.status)
    || (row.kind === 'relay' && ['unreachable', 'denied', 'incompatible'].includes(relays.get(row.host)?.health ?? '')));
  const visible = issues ? problems : rows;
  return <Stack className="detail-panel station-list" gap="md">
    <Group justify="space-between" gap="sm">
      <SegmentedControl value={group} onChange={setGroup} data={(['all', 'relays', 'discovery', 'probes'] as const)
        .map((value) => ({ value, label: t(`stations.${value}`) }))} />
      <Group gap="md" justify="space-between" className="station-filter">
        <Text size="xs" c="dimmed">{t('monitor.tried', { tried: rows.filter((r) => r.attempts > 0).length, total: rows.length })}</Text>
        <Checkbox checked={issues} onChange={(event) => setIssues(event.currentTarget.checked)}
          label={t('monitor.issues', { total: problems.length })} />
      </Group>
    </Group>
    {visible.length ? <div>
      <div className="station-columns station-head">
        <span>{t('stations.host')}</span><span>{t('stations.status')}</span><span>{t('stations.ratio')}</span>
        <span>{t('stations.duration')}</span><span>{t('stations.updated')}</span>
      </div>
      <Accordion variant="default" multiple defaultValue={focus?.host ? ['relay/' + focus.host] : []}>
        {visible.map((row) => <StationRow key={row.kind + '/' + row.host} row={row} now={report.now}
          links={row.kind === 'relay' ? links.filter((link) => link.host === row.host) : []}
          relay={row.kind === 'relay' ? relays.get(row.host) : undefined} />)}
      </Accordion>
    </div> : <Text c="dimmed" size="sm" className="link-no-data">{issues ? t('stations.noIssues') : t('stations.empty')}</Text>}
  </Stack>;
}
