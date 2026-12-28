import { useTranslation } from 'react-i18next';
import { Accordion, Anchor, Button, Group, Stack, Text } from '@mantine/core';
import { IconAlertCircle, IconCircleCheck, IconRadar } from '@tabler/icons-react';
import { Link } from 'react-router-dom';
import { notifications } from '@mantine/notifications';
import { api, businessErrorText, read } from '../api/client';
import type { LinkCheck, LinkReport } from '../api/types';
import { formats, messageText } from '../i18n';
import { discoveryState, stationIssue } from '../linkMonitor';
import { formatLatency } from '../servicePresentation';
import { outcome, type StationFocus } from './StationList';
import { ErrorNotice, useCommand } from './shared';

export function NetworkReport({ report }: { report: LinkReport }) {
  const { t } = useTranslation();
  const mode = report.infrastructure_mode === 'private' ? t('network.private') :
    report.infrastructure_mode === 'hybrid' ? t('network.hybrid') : t('network.public');
  const homes = report.relays.filter((relay) => relay.health === 'connected').map((relay) => relay.host);
  const mappings = [report.mapped_v4 && 'IPv4', report.mapped_v6 && 'IPv6'].filter(Boolean);
  const discovery = [report.infrastructure_mode !== 'private' && t('network.public'), ...report.discovery_hosts].filter(Boolean);
  const reprobe = useCommand(() => read(api.POST('/api/v1/links/reprobe')), () => {
    notifications.show({ message: t('monitor.probeRequested') });
  });
  return <section className="link-network">
    <Group gap="sm" justify="space-between">
      <div className="row-content">
        <Text size="xs" c="dimmed">{mode} · {t('monitor.home')}</Text>
        <Text fw={600} c={!homes.length && report.relays.length ? 'orange' : undefined}>
          {homes.join(' · ') || (report.relays.length ? t('monitor.noHome') : t('monitor.disabled'))}
        </Text>
      </div>
      <Button size="sm" variant="light" leftSection={<IconRadar size={17} />} loading={reprobe.isPending}
        onClick={() => reprobe.mutate(undefined)}>{t('monitor.reprobe')}</Button>
    </Group>
    <ErrorNotice error={reprobe.error} />
    <Accordion variant="default" chevronPosition="left"><Accordion.Item value="network">
      <Accordion.Control>
        <Text size="sm" c="dimmed">{t(`network.lan_${report.lan.status}`)} · {t('monitor.mapping')} · {mappings.join(' / ') || (report.probes_enabled ? t('monitor.notObserved') : t('monitor.disabled'))}
          {report.mapping_varies && ' · ' + t('monitor.varies')}
          {report.proxy_host && ' · ' + t('network.proxyOn')}</Text>
      </Accordion.Control>
      <Accordion.Panel>
        <Stack gap="md">
          <Group justify="space-between" gap="xs">
            <Text size="sm">{t('monitor.started', { time: formats.dateTime(report.started_at) })}</Text>
            <Anchor size="sm" component={Link} to="/settings?view=network" state={{ back: true }}>{t('monitor.settings')}</Anchor>
          </Group>
          <div className="link-diagnostics">
            {report.lan.reason && <><Text size="xs" c="dimmed">{t('network.discoveryLan')}</Text>
              <Text size="sm" c="orange">{messageText(report.lan.reason)}</Text></>}
            <Text size="xs" c="dimmed">{t('network.discovery')}</Text><Text size="sm">{discovery.join(' · ') || t('monitor.disabled')}</Text>
            <Text size="xs" c="dimmed">{t('network.proxy')}</Text><Text size="sm">{report.proxy_host || t('monitor.disabled')}</Text>
          </div>
          {!!report.relay_changes.length && <Stack gap={4}>
            <Text size="sm" fw={600}>{t('monitor.relayEvents')}</Text>
            {report.relay_changes.slice(0, 6).map((event, index) => <Group gap="sm" key={event.at + '/' + index} wrap="nowrap" align="flex-start">
              <Text size="xs" c="dimmed">{formats.time(event.at)}</Text>
              <Text size="xs" className="row-content">{event.connected.join(' · ') || t('monitor.noHome')}</Text>
            </Group>)}
          </Stack>}
        </Stack>
      </Accordion.Panel>
    </Accordion.Item></Accordion>
  </section>;
}

function DiscoveryResult({ value }: { value: LinkCheck['remote'] }) {
  const { t } = useTranslation();
  const state = discoveryState(value);
  const hints = [...value.relay_hosts, value.has_direct_hints && t('monitor.directHint')].filter(Boolean);
  const details = value.sources.length ? [] : [
    value.missing > 0 && state !== 'missing' && t('monitor.partialMissing', { total: value.missing }),
    value.failures > 0 && state !== 'failed' && t('monitor.partialFailure', { total: value.failures }),
    value.timed_out && state !== 'timedOut' && t('monitor.partialTimeout'),
  ].filter(Boolean);
  return <div>
    {(hints.length > 0 || !value.sources.length || state === 'empty') && <Text size="sm" c={hints.length ? undefined : value.enabled ? 'orange' : 'dimmed'}>
      {hints.join(' · ') || t(`monitor.lookup_${state}`)}
    </Text>}
    {!!details.length && <Text size="xs" c="dimmed">{details.join(' · ')}</Text>}
    {value.sources.map(({ kind, host, result }, index) => <Text key={kind + host + index} size="xs"
      c={stationIssue(result.status) ? 'orange' : 'dimmed'}>
      {t(`stations.kind_${kind}`)} · {host} · {outcome(result.status, result)} · {formatLatency(result.elapsed_ms)}
    </Text>)}
  </div>;
}

export function CheckResult({ check, peer, inspect }: {
  check: LinkCheck; peer: string; inspect: (focus: StationFocus) => void;
}) {
  const { t } = useTranslation();
  const { directory_error: error, diagnosis } = check;
  const issue = diagnosis !== 'responded';
  const relay = diagnosis === 'relay_unavailable';
  const discovery = diagnosis === 'record_missing' || diagnosis === 'lookup_failed';
  return <Accordion className="link-check" data-error={issue} aria-live="polite">
    <Accordion.Item value="result">
      <Accordion.Control icon={issue ? <IconAlertCircle size={18} /> : <IconCircleCheck size={18} />}>
        <Group gap="xs" wrap="nowrap">
          <Text span size="sm" fw={500} className="row-content">{t(`monitor.check_${diagnosis}`)}</Text>
          <Text span size="xs" c="dimmed">{formats.time(check.at)}</Text>
        </Group>
      </Accordion.Control>
      <Accordion.Panel>
        <div className="link-diagnostics">
          <Text size="xs" c="dimmed">{t('monitor.directory')}</Text>
          <Text size="sm">{error ? businessErrorText(error) + ' · ' + error.code : t('monitor.responded')} · {formatLatency(check.directory_ms)}</Text>
          <Text size="xs" c="dimmed">{t('network.discoveryLan')}</Text>
          <Text size="sm">{check.lan_addresses.join(' · ') || t('monitor.notObserved')}</Text>
          <Text size="xs" c="dimmed">{t('network.history')}</Text>
          <Text size="sm">{check.history_addresses.join(' · ') || t('monitor.notObserved')}</Text>
          {check.fixed_addresses.length > 0 && <>
            <Text size="xs" c="dimmed">{t('device.addresses')}</Text>
            <Stack gap="xs">{check.fixed_addresses.map(({ address, resolved, state }) => <div key={address}>
              <Text size="sm" className="mono">{address}</Text>
              <Text size="xs" c={state === 'verified' ? 'teal' : state === 'reachable' ? 'dimmed' : 'orange'}>
                {[t(`network.address_${state}`), ...resolved].join(' · ')}
              </Text>
            </div>)}</Stack>
          </>}
          <Text size="xs" c="dimmed">{t('monitor.localRecord')}</Text><DiscoveryResult value={check.local} />
          <Text size="xs" c="dimmed">{t('monitor.remoteRecord')}</Text><DiscoveryResult value={check.remote} />
          {check.proxy !== 'disabled' && <><Text size="xs" c="dimmed">{t('monitor.proxyPort')}</Text>
            <Text size="sm">{t(`monitor.proxy_${check.proxy}`)}</Text></>}
        </div>
        {(relay || discovery) && <Anchor component="button" size="sm" mt="sm"
          onClick={() => inspect({ group: relay ? 'relays' : 'discovery' })}>
          {t(relay ? 'monitor.inspectRelays' : 'monitor.inspectDiscovery')}
        </Anchor>}
        {['proxy_unreachable', 'no_discovery', 'lan_missing'].includes(diagnosis) &&
          <Anchor component={Link} to="/settings?view=network" state={{ back: true }} size="sm" mt="sm">{t('monitor.settings')}</Anchor>}
        {['fixed_mismatch', 'fixed_unreachable'].includes(diagnosis) &&
          <Anchor component={Link} to={`/devices/${peer}`} state={{ back: true }} size="sm" mt="sm">{t('device.addresses')}</Anchor>}
      </Accordion.Panel>
    </Accordion.Item>
  </Accordion>;
}
