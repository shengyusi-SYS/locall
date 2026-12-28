import { useState } from 'react';
import { useTranslation } from 'react-i18next';
import { Link, useLocation, useSearchParams } from 'react-router-dom';
import { Accordion, Button, Group, Stack, Text } from '@mantine/core';
import { useQuery } from '@tanstack/react-query';
import { IconDeviceDesktop, IconShare } from '@tabler/icons-react';
import { api, read } from '../api/client';
import { devicesQuery, nodeQuery } from '../api/queries';
import type { ProvidedService } from '../api/types';
import { deviceOptions } from '../deviceNames';
import { channelName } from '../i18n';
import { activeFlows, serviceConnection, serviceConnectionLabel } from '../servicePresentation';
import { ServiceShareDialog } from './ServiceControls';
import { ShareLinks } from './ShareLinks';
import { LinkPaths } from './LinkPaths';
import { ErrorNotice, SectionHeader, useCommand } from './shared';

export function ServiceRecipients({ service, peer, adapter }: { service: ProvidedService; peer?: string | null; adapter?: string }) {
  const { t } = useTranslation();
  const { data: node } = useQuery(nodeQuery);
  const devices = useQuery(devicesQuery);
  const labels = deviceOptions(devices.data ?? []);
  const shared = service.shared_with;
  const [adding, setAdding] = useState(false);
  const [params, setParams] = useSearchParams();
  const { state: navigationState } = useLocation();
  const expanded = (params.get('recipient') ?? peer) || null;
  function setExpanded(id: string | null) {
    const next = new URLSearchParams(params);
    if (id === (peer ?? null)) next.delete('recipient');
    else next.set('recipient', id ?? '');
    setParams(next, { replace: true, state: navigationState });
    setConfirm(undefined);
  }
  const [confirm, setConfirm] = useState<string>();
  const revoke = useCommand((id: string) => read(api.DELETE('/api/v1/services/{service_id}/grants/{peer_id}', {
    params: { path: { service_id: service.id, peer_id: id } },
  })), () => setExpanded(null));
  return <>
    <section>
      <SectionHeader title={t('service.devices')} count={shared.length} action={service.enabled !== false &&
        <Button variant="light" leftSection={<IconShare size={16} />} onClick={() => setAdding(true)}>{t('sharing.share')}</Button>} />
      {adding && <ServiceShareDialog serviceId={service.id} onClose={() => setAdding(false)} />}
      <Accordion variant="filled" value={expanded} onChange={setExpanded} className="connections">
        {shared.map(({ peer_id, name }) => {
          const label = labels.find((item) => item.value === peer_id)?.label ?? name;
          const link = service.enabled === false ? undefined : serviceConnection(node, 'incoming', peer_id, service.id);
          const endpoint = service.endpoints.find((item) => item.id === link?.last_attempt?.endpoint_id);
          const state = link?.active_flows ? serviceConnectionLabel(link, true) : link?.state === 'connected' ? t('link.idle')
            : link?.idle_released_at != null ? t('monitor.onDemand') : t('service.authorized');
          return <Accordion.Item value={peer_id} key={peer_id}>
            <Accordion.Control icon={<IconDeviceDesktop size={18} />}>
              <Group wrap="nowrap" gap="sm" pr="xs">
                <Text span className="row-content" size="sm" fw={600}>{label}</Text>
                <Text span size="xs" c={activeFlows(link) ? 'teal' : 'dimmed'}>{state}</Text>
              </Group>
            </Accordion.Control>
            <Accordion.Panel>{expanded === peer_id && <Stack gap="sm">
              {confirm === peer_id ? <Stack gap="xs">
                <Text size="sm" fw={500}>{t('service.stopTitle', { name: label })}</Text>
                {!!link?.active_flows && <Text size="xs" c="dimmed">{t('service.stopMessage', { service: service.name })}</Text>}
                <ErrorNotice error={revoke.error} />
                <Group justify="end" gap="xs">
                  <Button variant="default" disabled={revoke.isPending} onClick={() => setConfirm(undefined)}>{t('common.cancel')}</Button>
                  <Button color="red" loading={revoke.isPending} onClick={() => revoke.mutate(peer_id)}>{t('service.stop')}</Button>
                </Group>
              </Stack> : <Group justify="space-between" gap={4}>
                <Button component={Link} to={`/devices/${peer_id}`} state={{ back: true }} variant="subtle">{t('device.details')}</Button>
                <Button variant="subtle" color="red" disabled={revoke.isPending} onClick={() => { revoke.reset(); setConfirm(peer_id); }}>{t('service.stop')}</Button>
              </Group>}
              {service.enabled !== false && <LinkPaths peer={peer_id} service={{ id: service.id, direction: 'incoming', name: service.name, mode: service.link_mode, connection: link }}
                endpointName={channelName(adapter, endpoint?.name) || endpoint?.target} />}
            </Stack>}</Accordion.Panel>
          </Accordion.Item>;
        })}
      </Accordion>
    </section>
    <ShareLinks serviceId={service.id} />
  </>;
}
