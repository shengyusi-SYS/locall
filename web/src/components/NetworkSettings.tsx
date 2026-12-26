import { useTranslation } from 'react-i18next';
import { useEffect, useRef, useState } from 'react';
import { useDidUpdate } from '@mantine/hooks';
import { Link, useLocation } from 'react-router-dom';
import { Accordion, Button, Group, SegmentedControl, Skeleton, Stack, Switch, Text, Textarea, TextInput, Title } from '@mantine/core';
import { IconActivity, IconBrandCloudflare } from '@tabler/icons-react';
import { addWorker } from '../cloudflare';
import { useLocalizedForm } from '../useLocalizedForm';
import { notifications } from '@mantine/notifications';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { api, read } from '../api/client';
import { linksQuery, nodeQuery, settingsQuery } from '../api/queries';
import type { NodeView, Settings } from '../api/types';
import { CloudflareSetup } from './CloudflareSetup';
import { ErrorNotice, useCommand } from './shared';
import { DirectPort, NetworkEgress, TcpPunch } from './NetworkAccess';
import { networkPatch, networkValues } from '../networkDraft';
import { TransportTuning } from './TransportTuning';

const networkLabels = { direct_port: 'network.directPort', tcp: 'network.tcpPunch', infrastructure: 'network.infrastructure', transport: 'tuning.title', egress: 'network.egress' } as const;
type NetworkProps = { settings: Settings; node?: NodeView };

export function PendingChanges({ settings, node, dirty }: NetworkProps & { dirty: boolean }) {
  const { t } = useTranslation();
  const client = useQueryClient();
  const summary = useRef<HTMLDivElement>(null);
  const pending = settings.network_pending;
  const apply = useCommand(async () => {
    const result = await read(api.POST('/api/v1/runtime/restart'));
    await Promise.all([nodeQuery, settingsQuery].map(({ queryKey }) => client.cancelQueries({ queryKey })));
    client.setQueryData(nodeQuery.queryKey, result);
    client.setQueryData(settingsQuery.queryKey, (current) => current && ({
      ...current, network_pending: result.network_pending,
      active_transport: result.active_transport, active_egress: result.active_egress,
    }));
    if (result.runtime === 'running' && !result.network_pending.length) notifications.show({ message: t('network.applied') });
  });
  useDidUpdate(() => {
    if (!dirty) summary.current?.scrollIntoView({ block: 'nearest' });
  }, [dirty, settings.management_listen]);
  useDidUpdate(() => {
    if (apply.isError && !pending.length && node?.runtime === 'running') apply.reset();
  }, [pending.length, node?.runtime]);
  if (!pending.length && !settings.management_pending) return <ErrorNotice error={apply.error} />;
  return <div className="settings-pending" ref={summary}>
    <Stack gap="xs" role="status">
      <Title order={2}>{t('settings.pending')}</Title>
      {pending.length > 0 && <Group justify="space-between" gap="sm">
        <div className="settings-pending-network">
          <Text size="sm">{t('network.pending', { changes: pending.map((key) => t(networkLabels[key])).join(t('common.separator')) })}</Text>
          {dirty ? <Text size="xs" c="dimmed">{t('network.unsaved')}</Text> : node?.active_flows ?
            <Text size="xs" c="orange">{t('network.restart', { count: node.active_flows })}</Text> : null}
        </div>
        <Button disabled={dirty || node?.runtime !== 'running'} loading={apply.isPending}
          onClick={() => apply.mutate(undefined)}>{t('network.apply')}</Button>
      </Group>}
      {settings.management_pending && <Text size="sm">{t('settings.savedAddress', { address: settings.management_listen })}</Text>}
    </Stack>
    <ErrorNotice error={apply.error} />
  </div>;
}

export function NetworkSettings({ settings, node, onDirty }: NetworkProps & { onDirty: (changed: boolean) => void }) {
  const { t } = useTranslation();
  const client = useQueryClient();
  const [cloudflare, setCloudflare] = useState(false);
  const draftKey = ['network-draft', useLocation().key];
  const [draft] = useState(() => client.getQueryData<{
    values: ReturnType<typeof networkValues>; advanced: string | null;
  }>(draftKey));
  const [advanced, setAdvanced] = useState<string | null>(draft?.advanced ?? null);
  const network = useQuery({
    queryKey: ['interfaces'], queryFn: () => read(api.GET('/api/v1/settings/interfaces')),
    refetchInterval: node?.runtime === 'running' ? 5000 : false,
  });
  const running = node?.runtime === 'running';
  const links = useQuery({ ...linksQuery, enabled: running });
  const report = running ? links.data : undefined;
  const form = useLocalizedForm({
    name: 'network',
    initialValues: networkValues(settings),
    validate: {
      directPort: (value, { ip, port }) => {
        if (value === 0) return null;
        if (!Number(value)) return t('port.range');
        return ip.trim() && Number(value) === Number(port) ? t('network.conflict') : null;
      },
      probes: (value, { probeMode }) => probeMode === 'custom' && !value.trim() ? t('network.probesRequired') : null,
      ip: (value) => {
        const ip = value.trim();
        if (!ip || ip.includes(':')) return null;
        return /^\d{1,3}(\.\d{1,3}){3}$/.test(ip) ? null : t('network.ipRequired');
      },
      port: (port, { ip, candidate }) => ip.trim() && candidate.trim() && !port ? t('network.fixedPort') : null,
    },
  });
  const { egress } = form.values;
  const changed = form.isDirty();
  const restore = (data: Settings) => {
    const values = networkValues(data);
    form.setValues(values);
    form.resetDirty(values);
  };
  useEffect(() => { onDirty(changed); }, [changed, onDirty]);
  useEffect(() => {
    if (!changed) restore(settings);
  }, [settings, changed]);
  // A detour to the monitor returns to the same history entry. Restore
  // edits against the saved values so the form still sends a partial patch.
  useEffect(() => {
    if (!draft) return;
    form.setValues(draft.values);
    client.removeQueries({ queryKey: draftKey });
  }, []);
  const save = useCommand(async () => {
    const saved = await read(api.PATCH('/api/v1/settings', { body: networkPatch(form.values, form.isDirty) }));
    await client.cancelQueries({ queryKey: settingsQuery.queryKey });
    client.setQueryData(settingsQuery.queryKey, saved);
    restore(saved);
    onDirty(false);
    notifications.show({ message: t('network.saved') });
  });
  useDidUpdate(() => {
    if (save.isError) save.reset();
  }, [form.values]);
  const { infrastructure, proxy, probeMode } = form.values;
  const probeSummary = probeMode === 'disabled' ? t('common.off') : probeMode === 'custom' ? t('common.custom') : t('common.auto');
  const urlInput = { autoComplete: 'off', autoCapitalize: 'off', spellCheck: false, disabled: save.isPending };
  return <form onSubmit={form.onSubmit(() => { if (changed && !save.isPending) save.mutate(undefined); }, (errors) => {
    const field = Object.keys(errors)[0];
    if (field !== 'directPort') setAdvanced(field === 'probes' ? 'discovery' : 'tcp');
    requestAnimationFrame(() => form.getInputNode(field)?.focus());
  })}><Stack gap="md">
    <Group justify="space-between" gap="xs">
      <Title order={2}>{t('network.deviceDefaults')}</Title>
      <Button component={Link} to="/links?view=stations" state={{ back: true }} variant="subtle" size="compact-sm"
        onClick={() => { if (changed) client.setQueryData(draftKey, { values: form.values, advanced }); }}
        leftSection={<IconActivity size={16} />}>{t('monitor.title')}</Button>
    </Group>
    <Switch className="setting-switch" labelPosition="left" label={t('network.discoveryLan')} description={t('network.lanVisibility')} disabled={save.isPending}
      {...form.getInputProps('lan', { type: 'checkbox' })} />
    {report?.lan.status === 'unavailable' && form.values.lan && <Text size="xs" c="orange">{t('network.lan_unavailable')}</Text>}
    <DirectPort form={form} disabled={save.isPending} report={settings.network_pending.includes('direct_port') ? undefined : report} />
    {network.isPending && <Skeleton h={72} />}
    {network.data && <NetworkEgress network={network.data} value={egress} active={settings.active_egress}
      disabled={save.isPending} onChange={(value) => form.setFieldValue('egress', value)} />}
    <ErrorNotice error={network.error ?? (running && links.error)} />
    <Stack gap={6}>
      <Group justify="space-between" gap="xs">
        <Text size="sm" fw={500}>{t('network.discoveryRelay')}</Text>
        <Button size="compact-sm" variant="subtle" leftSection={<IconBrandCloudflare size={17} />}
          disabled={!node?.device_id || save.isPending} onClick={() => setCloudflare(true)}>{t('network.cloudflare')}</Button>
      </Group>
      {cloudflare && node && <CloudflareSetup deviceId={node.device_id} useHybrid={infrastructure === 'default'}
        onClose={() => setCloudflare(false)} onAdd={(origin) => {
          form.setValues(addWorker(form.values, origin));
          setCloudflare(false);
        }} />}
      <SegmentedControl aria-label={t('network.discoveryRelay')} fullWidth disabled={save.isPending}
        data={[
          { value: 'default', label: t('network.public') },
          { value: 'hybrid', label: t('network.hybrid') },
          { value: 'private', label: t('network.private') },
        ]} {...form.getInputProps('infrastructure')} />
      <Text size="xs" c="dimmed">
        {infrastructure === 'hybrid' ? t('network.hybridHint') : infrastructure === 'private' ? t('network.privateHint') : t('network.publicHint')}
        {infrastructure === 'hybrid' && probeMode === 'auto' && ' ' + t('network.stunHint')}
      </Text>
    </Stack>
    {infrastructure !== 'default' && <>
      <Textarea label={t('network.relay')} placeholder={t('network.lines')} autosize minRows={2} {...urlInput} {...form.getInputProps('relays')} />
      <Textarea label={t('network.discovery')} placeholder={t('network.lines')} autosize minRows={2} {...urlInput} {...form.getInputProps('discovery')} />
    </>}
    <div>
      <Title order={2} mt="sm">{t('settings.advanced')}</Title>
      <Accordion variant="filled" value={advanced} onChange={setAdvanced}>
        <Accordion.Item value="discovery">
          <Accordion.Control><Group component="span" justify="space-between" gap="xs" pr="xs">
            {t('network.discoveryOptions')}<Text component="span" size="xs" c="dimmed">
              {proxy.trim() ? t('network.proxyOn') : probeSummary}
            </Text>
          </Group></Accordion.Control>
          <Accordion.Panel><Stack gap="sm">
            <Stack gap={6}>
              <Text size="sm" fw={500}>{t('network.probes')}</Text>
              <SegmentedControl aria-label={t('network.probes')} fullWidth disabled={save.isPending}
                data={[{ value: 'auto', label: t('common.auto') }, { value: 'custom', label: t('common.custom') },
                  { value: 'disabled', label: t('common.off') }]} {...form.getInputProps('probeMode')} />
              {probeMode === 'custom'
                ? <Textarea label={t('network.probeServers')} description={t('network.probeHint')}
                    placeholder={'quic://qad.example.org:7842\nstun://stun.example.org:3478'} autosize minRows={2} {...urlInput} {...form.getInputProps('probes')} />
                : <Text size="xs" c="dimmed">{probeMode === 'disabled' ? t('network.noProbes') : t('network.autoProbes')}</Text>}
            </Stack>
            <TextInput label={t('network.proxy')} description={t('network.proxyHint')} placeholder="http://127.0.0.1:8080"
              {...urlInput} {...form.getInputProps('proxy')} />
          </Stack></Accordion.Panel>
        </Accordion.Item>
        <Accordion.Item value="tcp">
          <Accordion.Control><Group component="span" justify="space-between" gap="xs" pr="xs">
            {t('network.tcpPunch')}<Text component="span" size="xs" c="dimmed">{form.values.ip || (egress.mode !== 'interface' && !form.values.mapping) ? t('common.custom') : t('common.auto')}</Text>
          </Group></Accordion.Control>
          <Accordion.Panel><TcpPunch form={form} network={network.data} disabled={save.isPending} /></Accordion.Panel>
        </Accordion.Item>
      </Accordion>
      <TransportTuning value={form.values.transport} active={settings.active_transport}
        disabled={save.isPending} onChange={(value) => form.setFieldValue('transport', value)} />
    </div>
    {changed && <Stack className="network-save" gap="xs">
      <ErrorNotice error={save.error} />
      <Group justify="space-between" gap="sm">
        <Text c="dimmed" size="xs">{running ? t('network.saveHint') : t('network.nextStart')}</Text>
        <Group gap="xs" ml="auto">
          <Button variant="subtle" color="gray" disabled={save.isPending}
            onClick={() => { restore(settings); save.reset(); }}>{t('common.cancel')}</Button>
          <Button type="submit" loading={save.isPending}>{t('network.save')}</Button>
        </Group>
      </Group>
    </Stack>}
  </Stack></form>;
}
