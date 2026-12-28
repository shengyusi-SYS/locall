import { useLayoutEffect, useRef } from 'react';
import { useTranslation } from 'react-i18next';
import { Button, Group, SegmentedControl, Select, Stack, Text, UnstyledButton } from '@mantine/core';
import { IconActivity, IconArrowDownLeft, IconArrowUpRight, IconPlugConnected } from '@tabler/icons-react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { Link, Navigate, useLocation, useNavigate, useSearchParams } from 'react-router-dom';
import { api, read } from '../api/client';
import { devicesQuery, entriesQuery, forwardingAction, linksQuery, nodeQuery, servicesQuery, startForwarding } from '../api/queries';
import type { LinkReport, NodeView, PeerConnection } from '../api/types';
import { controlStatus, deviceOptions } from '../deviceNames';
import { formats } from '../i18n';
import { monitorUrl, preferredService, serviceLinks, type ServiceLink } from '../linkMonitor';
import { activeFlows, connectionPathLabel, formatLatency } from '../servicePresentation';
import type { DeviceOption } from '../serviceCatalog';
import { DevicePicker } from '../components/DevicePicker';
import { CheckResult, NetworkReport } from '../components/LinkDiagnostics';
import { LinkPaths, serviceStatus } from '../components/LinkPaths';
import { StationList, type StationFocus } from '../components/StationList';
import { ConnectionBadge, EmptyState, ErrorNotice, LoadingRows, PageHeader, useCommand } from '../components/shared';
import './Links.css';

type Inspect = (focus: StationFocus) => void;

function DeviceLinks({ peer, node, control, inspect }: {
  peer: string; node: NodeView; control?: PeerConnection; inspect: Inspect;
}) {
  const { t } = useTranslation();
  const { state } = useLocation();
  const [params, setParams] = useSearchParams();
  const entries = useQuery({ ...entriesQuery, refetchInterval: 10_000 });
  const services = useQuery({ ...servicesQuery, refetchInterval: 10_000 });
  const links = serviceLinks(peer, entries.data ?? [], services.data ?? [], node.service_connections);
  const direction = params.get('direction') ?? 'incoming';
  const selected = links.find((link) => link.id === params.get('service') && link.direction === direction);
  function choose(link?: ServiceLink) {
    setParams(link ? { peer, direction: link.direction, service: link.id } : { peer }, { replace: true, state });
  }
  const key = (link?: ServiceLink) => link ? link.direction + '/' + link.id : 'control';
  const label = (link?: ServiceLink) => link ? t(`monitor.${link.direction}`) + ' · ' + link.name : t('monitor.control');
  const items = [undefined, ...links];
  const missingSelection = !selected && params.has('service');
  const loadingSelection = missingSelection && (entries.isPending || services.isPending);
  return <>
    <ErrorNotice error={entries.error ?? services.error} />
    {missingSelection && !loadingSelection && <Text size="sm" c="dimmed">{t('monitor.noService')}</Text>}
    {loadingSelection ? <LoadingRows /> : <div className={links.length ? 'link-grid' : undefined}>
      {!!links.length && <nav className="link-list" aria-label={t('monitor.choose')}>
        {items.map((link) => {
          const path = link ? link.connection?.path : control?.control?.path;
          const rtt = link ? link.connection?.quality?.rtt_ms : control?.control?.rtt_ms;
          const active = activeFlows(link?.connection);
          const Icon = link ? link.direction === 'outgoing' ? IconArrowDownLeft : IconArrowUpRight : IconActivity;
          return <UnstyledButton key={key(link)} className="link-item" aria-pressed={selected === link}
            onClick={() => choose(link)} title={label(link)}>
            <Icon size={17} aria-hidden />
            <span className="row-content">
              <Group component="span" wrap="nowrap" justify="space-between" gap={6}>
                <Text span size="sm" fw={600} lineClamp={2}>{link?.name ?? t('monitor.control')}</Text>
                {path && rtt != null && <Text span size="xs" c="dimmed" textWrap="nowrap">{formatLatency(rtt)}</Text>}
              </Group>
              <Text span size="xs" c={active ? 'teal' : 'dimmed'}>{link ? t(`monitor.${link.direction}`) : t('monitor.directory')}
                {' · ' + (path ? connectionPathLabel(path, link?.connection?.quality?.active_paths) : link ? serviceStatus(link)
                  : control?.state === 'connected' ? t('monitor.noSelection') : t(controlStatus(control).label))}</Text>
            </span>
          </UnstyledButton>;
        })}
      </nav>}
      {!!links.length && <Select className="link-mobile-picker" aria-label={t('monitor.choose')} value={key(selected)} allowDeselect={false}
        data={items.map((link) => ({ value: key(link), label: label(link) }))}
        onChange={(value) => choose(links.find((link) => key(link) === value))} />}
      <LinkPaths key={key(selected)} service={selected} peer={peer} control={control} inspect={inspect} />
    </div>}
  </>;
}

function Monitor({ report, node, options, peer, stations, inspect }: {
  report: LinkReport; node: NodeView; options: DeviceOption[]; peer: string; stations: boolean; inspect: Inspect;
}) {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const { state } = useLocation();
  const current = options.find((option) => option.value === peer);
  const control = current?.connection;
  const check = useCommand(() => read(api.POST('/api/v1/links/check/{peer_id}', { params: { path: { peer_id: peer } } })));
  const recovered = check.data?.directory_error && control?.directory_ready && (control.directory_attempt?.at ?? 0) > check.data.at;
  if (stations) return <>
    <NetworkReport report={report} />
    <StationList report={report} node={node} devices={options} focus={state?.focus} />
  </>;
  return <section className="detail-panel link-device">
    {options.length ? <div className="link-content">
      <div className="link-peer-picker">
        <DevicePicker single running options={options} current={current} onSelect={(id) => {
          if (id && id !== peer) navigate(monitorUrl(id, preferredService(node.service_connections, id)), { replace: true, state });
        }} />
      </div>
      {!current ? <Text c="dimmed">{t('device.missing')}</Text> : <>
        <Group justify="space-between" gap="xs" className="link-peer-controls">
          <div className="row-content">
            <ConnectionBadge connection={control} />
            {control?.state !== 'connected' && control?.state !== 'degraded' && control?.last_seen_at != null &&
              <Text size="xs" c="dimmed" mt={4}>{t('device.lastSeen', { time: formats.dateTime(control.last_seen_at) })}</Text>}
          </div>
          <Button variant="light" loading={check.isPending} onClick={() => check.mutate(undefined)} leftSection={<IconPlugConnected size={17} />}>
            {t('monitor.check')}
          </Button>
        </Group>
        <ErrorNotice error={check.error} />
        {check.isPending && <Text size="sm" role="status" c="dimmed">{t('monitor.checking')}</Text>}
        {check.data && !recovered && <CheckResult check={check.data} peer={peer} inspect={inspect} />}
        <DeviceLinks peer={peer} node={node} control={control} inspect={inspect} />
      </>}
    </div> : <EmptyState title={t('monitor.noPeers')} action={<Button component={Link} to="/pair">{t('device.pair')}</Button>} />}
  </section>;
}

export function LinksPage() {
  const { t } = useTranslation();
  const client = useQueryClient();
  const { state } = useLocation();
  const [params, setParams] = useSearchParams();
  const panel = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    panel.current?.closest('.detail-scroll')?.scrollTo({ top: 0 });
  }, [params]);
  const node = useQuery(nodeQuery);
  const devices = useQuery({ ...devicesQuery, refetchInterval: 10_000 });
  const data = node.data;
  const running = data?.runtime === 'running';
  const start = useCommand(() => startForwarding(client));
  const report = useQuery({ ...linksQuery, enabled: running });
  const options = deviceOptions(devices.data ?? [], data?.connections);
  const peer = params.get('peer') ?? '';
  const stations = params.get('view') === 'stations';
  if (running && !stations && !peer && options.length) {
    const active = preferredService(data.service_connections);
    return <Navigate replace state={state} to={monitorUrl(active?.peer_id ?? options[0].value, active)} />;
  }
  function changeView(view: string, focus?: StationFocus) {
    const next = new URLSearchParams(params);
    if (view === 'stations') next.set('view', view);
    else next.delete('view');
    setParams(next, { replace: true, state: { ...state, focus } });
  }
  return <>
    <PageHeader title={t('monitor.title')} action={running && <SegmentedControl
      value={stations ? 'stations' : 'paths'} onChange={(view) => changeView(view)} data={[
        { value: 'paths', label: t('monitor.paths') }, { value: 'stations', label: t('monitor.stations') },
      ]} />} />
    <Stack gap="lg" className="link-monitor" ref={panel}>
      <ErrorNotice error={devices.error ?? node.error ?? start.error} />
      {node.isPending ? <LoadingRows /> : !data ? null : data.runtime === 'waiting' ? <EmptyState title={t('status.waiting')} action={null} />
        : !running ? <EmptyState title={t('error.stopped')} action={
        <Button loading={start.isPending} disabled={forwardingAction(data.runtime) !== 'start'}
          onClick={() => start.mutate(undefined)}>{t('node.start')}</Button>
      } /> : report.error ? <ErrorNotice error={report.error} /> : !report.data || (!stations && devices.isPending) ? <LoadingRows />
        : <Monitor key={peer + report.data.started_at} report={report.data} node={data} options={options}
          peer={peer} stations={stations} inspect={(focus) => changeView('stations', focus)} />}
    </Stack>
  </>;
}
