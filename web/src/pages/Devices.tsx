import { useTranslation } from 'react-i18next';
import { formats } from '../i18n';
import { useState } from 'react';
import { Accordion, Button, Group, Paper, Stack, Text, Textarea } from '@mantine/core';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { Link, useNavigate, useParams } from 'react-router-dom';
import { IconPencil } from '@tabler/icons-react';
import { api, read } from '../api/client';
import { monitorUrl } from '../linkMonitor';
import { defaultDirectPort } from '../networkDraft';
import { devicesQuery, nodeQuery, useRefreshDirectory } from '../api/queries';
import type { Device } from '../api/types';
import { activeFlows, egressFallback, interfaceLabel } from '../servicePresentation';
import { DeviceAliasDialog } from '../components/DeviceNaming';
import { TrafficSummary } from '../components/TrafficSummary';
import {
  ConnectionBadge, CopyValue, EmptyState, ErrorNotice, FormActions, FormModal, LoadingRows, ObjectError,
  PageHeader, useConfirmation,
} from '../components/shared';

function FixedAddresses({ device, onClose }: { device: Device; onClose: () => void }) {
  const { t } = useTranslation();
  const client = useQueryClient();
  const initial = device.fixed_addresses.join('\n');
  const [draft, setDraft] = useState(initial);
  const addresses = draft.split('\n').map((address) => address.trim()).filter(Boolean);
  const unchanged = initial === addresses.join('\n');
  const save = useMutation({
    mutationFn: () => read(api.PUT('/api/v1/devices/{peer_id}/addresses', {
      params: { path: { peer_id: device.peer_id } }, body: addresses,
    })),
    onSuccess: (updated) => {
      client.setQueryData(devicesQuery.queryKey, (items) => items?.map((item) => item.peer_id === device.peer_id ? updated : item));
      onClose();
    },
  });
  return <FormModal title={t('device.addresses')} opened onClose={onClose} submitting={save.isPending}>
    <form onSubmit={(event) => {
      event.preventDefault();
      if (!save.isPending && !unchanged) save.mutate();
    }}><Stack>
      <Textarea aria-label={t('device.addresses')} description={t('device.addressHint', { port: defaultDirectPort })} value={draft}
        onChange={(event) => { setDraft(event.currentTarget.value); if (save.isError) save.reset(); }}
        placeholder={'nas.example.org\n192.168.1.20:4600'}
        autoCapitalize="off" spellCheck={false} autoComplete="off" autosize minRows={3} maxRows={8} disabled={save.isPending} />
      <ErrorNotice error={save.error} />
      <FormActions loading={save.isPending} disabled={unchanged} onCancel={onClose} />
    </Stack></form>
  </FormModal>;
}

export function DeviceDetailPage() {
  const { t } = useTranslation();
  const { id = '' } = useParams();
  const navigate = useNavigate();
  const { data: node } = useQuery(nodeQuery);
  const devices = useQuery(devicesQuery);
  const refresh = useRefreshDirectory();
  const device = devices.data?.find((item) => item.peer_id === id);
  const connection = node?.connections?.find((item) => item.peer_id === id);
  const links = node?.service_connections.filter((link) => link.peer_id === id) ?? [];
  const flows = links.reduce((total, link) => total + activeFlows(link), 0);
  const [editingAlias, setEditingAlias] = useState(false);
  const [editingAddresses, setEditingAddresses] = useState(false);
  const fallback = egressFallback(connection?.local_egress);
  const { confirm, dialog } = useConfirmation();

  if (devices.isPending) return <LoadingRows />;
  if (!device) return devices.error
    ? <Stack><ErrorNotice error={devices.error} /><Button variant="default" loading={devices.isFetching} onClick={() => void devices.refetch()}>{t('device.reload')}</Button></Stack>
    : <EmptyState title={t('device.missing')} action={<Button component={Link} to="/" variant="light">{t('nav.back')}</Button>} />;

  return <div className="page-narrow device-page">
    <PageHeader title={device.name} subtitle={device.alias ? t('device.name', { name: device.reported_name }) : undefined}
      action={!device.guest && <Button variant="default" leftSection={<IconPencil size={16} />} onClick={() => setEditingAlias(true)}>{t('device.setAlias')}</Button>} />
    <Paper className="detail-panel">
      <Stack gap="lg">
        {node?.runtime === 'running' && <Stack gap="sm">
          <Group gap="sm">
            <ConnectionBadge connection={connection} />
            {connection?.local_egress && <Text size="xs" c="dimmed">{interfaceLabel(connection.local_egress, true)}</Text>}
            {connection?.last_seen_at != null && <Text size="xs" c="dimmed">{t('device.lastSeen', { time: formats.dateTime(connection.last_seen_at) })}</Text>}
          </Group>
          {fallback && <Text size="xs" c="orange">{fallback}</Text>}
          {connection?.state !== 'connected' && connection?.idle_released_at == null && <Group justify="space-between" gap="xs">
            <div className="row-content">
              {refresh.error ? <ErrorNotice error={refresh.error} /> : connection?.state !== 'degraded' && <ObjectError error={connection?.last_error} />}
            </div>
            <Button variant="light" loading={refresh.isPending} onClick={() => refresh.mutate(id)}>{t('workspace.refreshDevice')}</Button>
          </Group>}
          {flows > 0 && <Text size="sm" fw={500}>{t('device.flows', { count: flows })}</Text>}
          <TrafficSummary links={links} />
        </Stack>}
        <Group grow gap="xs">
          {!device.guest && <Button component={Link} variant="light" to={`/?peer=${id}`}>{t('device.services')}</Button>}
          <Button component={Link} variant="default" to={monitorUrl(id)} state={{ back: true }}>{t('monitor.title')}</Button>
        </Group>
        {!device.guest && <Stack gap={0}>
          <Group justify="space-between">
            <Text size="sm" fw={500}>{t('device.addresses')}</Text>
            <Button variant="subtle" size="compact-sm" onClick={() => setEditingAddresses(true)}>
              {device.fixed_addresses.length ? t('common.manage') : t('device.addAddress')}
            </Button>
          </Group>
          {device.fixed_addresses.map((address) => <CopyValue key={address} value={address} />)}
        </Stack>}
        <Accordion><Accordion.Item value="identity">
          <Accordion.Control>{t('device.id')}</Accordion.Control>
          <Accordion.Panel>
            <Text size="xs" c="dimmed">{device.guest ? t('sharing.viaLink') : t('device.paired', { date: formats.dateTime(device.paired_at) })}</Text>
            <CopyValue value={device.peer_id} />
          </Accordion.Panel>
        </Accordion.Item></Accordion>
      </Stack>
    </Paper>
    {!device.guest && <Group justify="flex-end" mt="md"><Button variant="subtle" color="red" onClick={() => confirm({
      title: t('device.unpairTitle', { name: device.name }), description: t('device.unpairMessage'), label: t('device.unpair'),
      action: async () => {
        await read(api.DELETE('/api/v1/devices/{peer_id}', { params: { path: { peer_id: id } } }));
        navigate('/', { replace: true });
      },
    })}>{t('device.unpair')}</Button></Group>}
    {editingAlias && <DeviceAliasDialog device={device} onClose={() => setEditingAlias(false)} />}
    {editingAddresses && <FixedAddresses device={device} onClose={() => setEditingAddresses(false)} />}
    {dialog}
  </div>;
}
