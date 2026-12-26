import { useLayoutEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { Button, Group, PasswordInput, Stack, Switch, Tabs, Text, TextInput, Title } from '@mantine/core';
import { useMediaQuery } from '@mantine/hooks';
import { IconActivity, IconApps, IconDeviceDesktop, IconLock, IconNetwork } from '@tabler/icons-react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { useLocation, useSearchParams } from 'react-router-dom';
import { version } from '../../package.json';
import { api, read } from '../api/client';
import { nodeQuery, setForwarding, settingsQuery } from '../api/queries';
import type { NodeView, Settings } from '../api/types';
import { AdapterSettings } from '../components/AdapterSettings';
import { DeviceNameForm } from '../components/DeviceNaming';
import { DiagnosticsDialog } from '../components/DiagnosticsDialog';
import { NetworkSettings, PendingChanges } from '../components/NetworkSettings';
import { CopyValue, ErrorNotice, FormActions, FormModal, LoadingRows, PageHeader, useCommand } from '../components/shared';
import { messageText } from '../i18n';
import { useSessionChange } from '../session';
import { useLocalizedForm } from '../useLocalizedForm';
import './Settings.css';

const sections = [
  ['device', 'settings.device', IconDeviceDesktop],
  ['network', 'settings.network', IconNetwork],
  ['adapters', 'settings.adapters', IconApps],
  ['access', 'settings.access', IconLock],
] as const;

export function SettingsPage({ local = false }: { local?: boolean }) {
  const { t } = useTranslation();
  const { state } = useLocation();
  const [params, setParams] = useSearchParams();
  const view = sections.find(([key]) => key === params.get('view'))?.[0] ?? 'device';
  const panel = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    panel.current?.closest('.detail-scroll')?.scrollTo({ top: 0 });
  }, [view]);
  const wide = useMediaQuery('(min-width: 48em)');
  const settings = useQuery(settingsQuery);
  const { data: node } = useQuery(nodeQuery);
  const [diagnosticsOpen, setDiagnosticsOpen] = useState(false);
  const [networkDirty, setNetworkDirty] = useState(false);
  const data = settings.data;
  return <>
    <PageHeader title={t('common.settings')} action={
      <Button variant="light" leftSection={<IconActivity size={18} />} onClick={() => setDiagnosticsOpen(true)}>{t('settings.diagnostics')}</Button>
    } />
    {settings.error && <Stack mb="md" align="start">
      <ErrorNotice error={settings.error} />
      <Button variant="default" loading={settings.isFetching} onClick={() => void settings.refetch()}>{t('common.reload')}</Button>
    </Stack>}
    {settings.isPending ? <LoadingRows /> : data && <Tabs className="settings" variant="pills" orientation={wide ? 'vertical' : 'horizontal'}
      value={view} onChange={(next) => {
        if (next && next !== view) setParams({ view: next }, { replace: true, state });
      }}>
      <Tabs.List aria-label={t('common.settings')}>
        {sections.map(([key, label, Icon]) =>
          <Tabs.Tab key={key} value={key} leftSection={<Icon size={18} aria-hidden />}>{t(label)}</Tabs.Tab>)}
      </Tabs.List>
      <div className="settings-body" ref={panel}>
        <Tabs.Panel value="device"><DeviceSettings settings={data} node={node} /></Tabs.Panel>
        <Tabs.Panel value="network"><NetworkSettings settings={data} node={node} onDirty={setNetworkDirty} /></Tabs.Panel>
        <Tabs.Panel value="adapters"><AdapterSettings /></Tabs.Panel>
        <Tabs.Panel value="access"><ManagementSettings settings={data} local={local} /></Tabs.Panel>
        <PendingChanges settings={data} node={node} dirty={networkDirty} />
      </div>
    </Tabs>}
    {diagnosticsOpen && <DiagnosticsDialog onClose={() => setDiagnosticsOpen(false)} />}
  </>;
}

function ManagementSettings({ settings, local }: { settings: Settings; local: boolean }) {
  const { t } = useTranslation();
  const [passwordOpen, setPasswordOpen] = useState(false);
  return <Stack gap="lg">
    <Group justify="space-between" gap="sm">
      <Title order={2}>{t('settings.password')}</Title>
      <Button variant="light" onClick={() => setPasswordOpen(true)}>{local ? t('settings.setPassword') : t('settings.changePassword')}</Button>
    </Group>
    {!window.locallHost?.fetch && <ManagementAddress settings={settings} />}
    {passwordOpen && <PasswordDialog local={local} onClose={() => setPasswordOpen(false)} />}
  </Stack>;
}

function ManagementAddress({ settings }: { settings: Settings }) {
  const { t } = useTranslation();
  const client = useQueryClient();
  const [listen, setListen] = useState<string>();
  const address = listen ?? settings.management_listen;
  const changed = address.trim() !== settings.management_listen;
  const mutation = useCommand(async () => {
    const result = await read(api.PATCH('/api/v1/settings', { body: { management_listen: address.trim() } }));
    await client.cancelQueries({ queryKey: settingsQuery.queryKey });
    client.setQueryData(settingsQuery.queryKey, result);
    setListen(undefined);
  });
  return <form onSubmit={(event) => {
    event.preventDefault();
    if (changed && address.trim() && !mutation.isPending) mutation.mutate(undefined);
  }}>
    <Stack gap="xs">
      <TextInput label={t('settings.listen')} placeholder="127.0.0.1:13131" autoCapitalize="off" autoComplete="off" spellCheck={false}
        disabled={mutation.isPending} value={address} error={!address.trim() && t('settings.addressRequired')}
        onChange={(event) => {
          if (!mutation.isIdle) mutation.reset();
          const value = event.currentTarget.value;
          setListen(value === settings.management_listen ? undefined : value);
        }} />
      <ErrorNotice error={mutation.error} />
      {changed && <Group justify="space-between" gap="sm">
        <Text size="xs" c="dimmed">{t('settings.restartHint')}</Text>
        <Button type="submit" loading={mutation.isPending} disabled={!address.trim()}>{t('settings.saveAddress')}</Button>
      </Group>}
      {mutation.isSuccess && !changed && !settings.management_pending &&
        <Text size="sm" c="teal" role="status">{t('common.saved')}</Text>}
    </Stack>
  </form>;
}

function DeviceSettings({ settings, node }: { settings: Settings; node?: NodeView }) {
  const { t } = useTranslation();
  const client = useQueryClient();
  const nativeHost = Boolean(window.locallHost?.fetch);
  const hosting = useQuery({ queryKey: ['hosting'], queryFn: () => read(api.GET('/api/v1/hosting')) });
  const running = useCommand((enabled: boolean) => setForwarding(client, enabled));
  const startup = useCommand(async (enabled: boolean) => {
    const result = await read(api.PATCH('/api/v1/hosting', { body: { enabled } }));
    client.setQueryData(['hosting'], result);
    client.setQueryData(settingsQuery.queryKey, (current) => current && ({ ...current, start_on_boot: result.enabled }));
  });
  const savedStartup = settings.start_on_boot ? t('common.on') : t('common.off');
  let startupDescription = hosting.data?.reason ? messageText(hosting.data.reason) : undefined;
  if (hosting.isError) startupDescription = t('settings.unknown', { saved: savedStartup });
  else if (hosting.data?.supported && hosting.data.enabled !== Boolean(settings.start_on_boot)) {
    startupDescription = t('settings.actual', { actual: hosting.data.enabled ? t('common.on') : t('common.off'), saved: savedStartup });
  }
  return <Stack gap="xl">
    <div>
      <Title order={2} mb="xs">{t('settings.name')}</Title>
      <DeviceNameForm name={settings.node_name} />
    </div>
    <Stack gap="md">
      <Switch className="setting-switch" labelPosition="left" label={t('settings.keep')}
        description={node?.active_flows ? t('settings.disconnect', { count: node.active_flows }) : nativeHost ? undefined : t('settings.background')}
        checked={running.isPending ? running.variables : settings.keep_running}
        disabled={running.isPending || node?.runtime === 'starting' || node?.runtime === 'stopping'}
        onChange={(event) => running.mutate(event.currentTarget.checked)} />
      <ErrorNotice error={running.error} />
      <Switch className="setting-switch" labelPosition="left" label={nativeHost ? t('settings.boot') : t('settings.login')}
        checked={startup.isPending ? startup.variables : hosting.data?.enabled ?? settings.start_on_boot}
        description={startupDescription}
        disabled={hosting.isError || !hosting.data?.supported || startup.isPending} onChange={(event) => startup.mutate(event.currentTarget.checked)} />
      <ErrorNotice error={startup.error} />
      {hosting.error && <Button variant="default" onClick={() => void hosting.refetch()}>{t('common.reload')}</Button>}
    </Stack>
    <div>
      <Group justify="space-between" gap="xs">
        {node?.device_id && <Title order={2}>{t('device.id')}</Title>}
        <Text size="xs" c="dimmed">Locall {version}</Text>
      </Group>
      {node?.device_id && <CopyValue value={node.device_id} />}
    </div>
  </Stack>;
}

function PasswordDialog({ local, onClose }: { local: boolean; onClose: () => void }) {
  const { t } = useTranslation();
  const form = useLocalizedForm({ initialValues: { current: '', next: '', confirm: '' }, validate: {
    current: (value) => local || value ? null : t('auth.currentRequired'),
    next: (value) => {
      const bytes = new TextEncoder().encode(value).length;
      return bytes >= 12 && bytes <= 1024 ? null : t('auth.length');
    },
    confirm: (value, values) => value === values.next ? null : t('auth.mismatch'),
  } });
  const mutation = useSessionChange(() => read(api.PUT('/api/v1/password', {
    body: { current_password: form.values.current, new_password: form.values.next },
  })), onClose);
  return <FormModal title={t('auth.setAdmin')} opened onClose={onClose} submitting={mutation.isPending}>
    <form onSubmit={form.onSubmit(() => { if (!mutation.isPending) mutation.mutate(undefined); })}><Stack>
      {!local && <PasswordInput label={t('auth.current')} autoComplete="current-password" disabled={mutation.isPending} {...form.getInputProps('current')} />}
      <PasswordInput label={t('auth.new')} autoComplete="new-password" disabled={mutation.isPending} {...form.getInputProps('next')} />
      <PasswordInput label={t('auth.confirm')} autoComplete="new-password" disabled={mutation.isPending} {...form.getInputProps('confirm')} />
      <ErrorNotice error={mutation.error} />
      <FormActions label={local ? t('settings.setPassword') : t('auth.change')} loading={mutation.isPending} onCancel={onClose} />
    </Stack></form>
  </FormModal>;
}
