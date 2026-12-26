import { useId, useRef, useState } from 'react';
import { ActionIcon, Button, Group, MultiSelect, NumberInput, SegmentedControl, Stack, Switch, Text, type NumberInputHandlers } from '@mantine/core';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { IconCheck, IconDeviceDesktop, IconMinus, IconPlus } from '@tabler/icons-react';
import { useTranslation } from 'react-i18next';
import { ApiError, errorText } from '../api/client';
import { adaptersQuery, devicesQuery, nodeQuery, servicesQuery } from '../api/queries';
import { deviceOptions } from '../deviceNames';
import type { components } from '../api/schema';
import type { ProvidedService } from '../api/types';
import { createShareLink, reviewShare, selectShare, shareService, type PendingShare, type Recipient } from '../shareService';
import { InviteCode } from './InviteCode';
import { shareLinksQuery, shareLinkStatus, StopClaims } from './ShareLinks';
import { ErrorNotice, FormModal, LoadingRows, useCommand, useConfirmation } from './shared';
import classes from './ServiceForm.module.css';

function RecipientPicker({ devices, selected, onChange, disabled }: {
  devices: { value: string; label: string }[];
  selected: string[];
  onChange: (value: string[]) => void;
  disabled: boolean;
}) {
  const { t } = useTranslation();
  if (!devices.length) return <Text size="sm" c="dimmed">{t('form.noDevices')}</Text>;
  if (devices.length > 3) return <MultiSelect className={classes.recipients} size="md" label={t('service.shareWith')}
    placeholder={selected.length ? undefined : t('form.devices')} data={devices} value={selected} onChange={onChange}
    disabled={disabled} searchable nothingFoundMessage={t('form.noDevices')} />;
  return <Stack gap={8} role="group" aria-label={t('service.shareWith')}>
    <Text size="sm" fw={500}>{t('service.shareWith')}</Text>
    <Group gap={8} className={classes.deviceChoices}>
      {devices.map(({ label, value }) => {
        const checked = selected.includes(value);
        return <Button key={value} variant={checked ? 'light' : 'default'} aria-pressed={checked} disabled={disabled}
          leftSection={checked ? <IconCheck size={17} /> : <IconDeviceDesktop size={17} />}
          onClick={() => onChange(checked ? selected.filter((id) => id !== value) : [...selected, value])}>{label}</Button>;
      })}
    </Group>
  </Stack>;
}

function DeviceLimit({ value, onChange, disabled }: {
  value: number | string; onChange: (value: number | string) => void; disabled: boolean;
}) {
  const { t } = useTranslation();
  const id = useId();
  const handlers = useRef<NumberInputHandlers>(null);
  const max = 4_294_967_295;
  return <Group gap="xs" justify="space-between">
    <Text component="label" htmlFor={id} size="sm" fw={500}>{t('sharing.limit')}</Text>
    <NumberInput id={id} value={value} onChange={onChange} min={1} max={max} clampBehavior="strict"
      allowDecimal={false} allowNegative={false} allowLeadingZeros={false} disabled={disabled} handlersRef={handlers}
      w={Math.max(144, String(value).length * 10 + 100)} styles={{ input: { textAlign: 'center', fontWeight: 600 } }}
      leftSectionWidth={44} leftSectionPointerEvents="all" rightSectionWidth={44} rightSectionPointerEvents="all"
      leftSection={<ActionIcon variant="subtle" aria-label={t('sharing.less')} disabled={disabled || Number(value) <= 1}
        onClick={() => handlers.current?.decrement()}><IconMinus size={17} /></ActionIcon>}
      rightSection={<ActionIcon variant="subtle" aria-label={t('sharing.more')} disabled={disabled || Number(value) >= max}
        onClick={() => handlers.current?.increment()}><IconPlus size={17} /></ActionIcon>} />
  </Group>;
}

function CreatedLink({ created, lan, onClose }: { created: components['schemas']['CreatedShareLink']; lan: boolean; onClose: () => void }) {
  const { t } = useTranslation();
  const { confirm, dialog } = useConfirmation();
  const links = useQuery(shareLinksQuery(created.link.service_id));
  const link = links.data?.find((item) => item.id === created.link.id) ?? created.link;
  const { title, timing } = shareLinkStatus(link);
  return <>
    <ErrorNotice error={links.error} />
    {link.closed || link.max_devices > 1 ? <Text ta="center" role="status" fw={500}>{title}</Text> : null}
    {!link.closed && <InviteCode service={link.service_name} lan={lan} invitation={created.text} description={timing} />}
    <Group justify="flex-end" gap="xs">
      <StopClaims link={link} confirm={confirm} />
      <Button variant="light" onClick={onClose}>{t('sharing.done')}</Button>
    </Group>
    {dialog}
  </>;
}

const durations = ['hour', 'day', 'week', 'permanent'] as const;
type Duration = typeof durations[number];

type ShareProps = { peerId?: string; retry?: PendingShare[]; onClose: () => void };

export default function ServiceShareDialog({ serviceId, ...props }: ShareProps & { serviceId: string }) {
  const { t } = useTranslation();
  const services = useQuery(servicesQuery);
  const devices = useQuery(devicesQuery);
  const service = services.data?.find(({ id }) => id === serviceId);
  const error = services.error ?? devices.error;
  if (!service || devices.isPending) return <FormModal title={t('service.share')} opened onClose={props.onClose}>
    {error ? <ErrorNotice error={error} /> : services.isPending || devices.isPending ? <LoadingRows />
      : <Text c="dimmed">{t('service.missing')}</Text>}
  </FormModal>;
  return <ShareForm key={service.id} {...props} service={service} devices={deviceOptions(devices.data ?? [])} error={error} />;
}

function ShareTarget({ service, changed }: { service: ProvidedService; changed: boolean }) {
  const { t } = useTranslation();
  const { program, adapter, endpoints } = service;
  const adapters = useQuery({ ...adaptersQuery, enabled: changed && !!adapter });
  const template = adapters.data?.find((item) => item.digest === adapter?.digest);
  return <Stack gap={4}>
    {changed && <Text size="sm" c="orange" role="alert">{t('form.changed')}</Text>}
    {changed && program && <Text className="mono" size="sm">
      {[program.executable, program.directory, ...(program.arguments ?? [])].filter(Boolean).join(' · ')}
    </Text>}
    {changed && adapter && <Text size="sm">{template?.name ?? adapter.digest.slice(0, 12)}</Text>}
    <Text size="sm" c="dimmed">{adapter ? t('form.basePort', { port: adapter.base_port })
      : endpoints.map((item) => item.web_url || item.protocol.toUpperCase() + ' ' + item.target).join(t('common.separator')) || t('service.waiting')}</Text>
  </Stack>;
}

function ShareForm({ service, devices, error, peerId, retry, onClose }: ShareProps & {
  service: ProvidedService; devices: Recipient[]; error: unknown;
}) {
  const { t } = useTranslation();
  const client = useQueryClient();
  const { data: node } = useQuery(nodeQuery);
  const [method, setMethod] = useState(peerId || retry ? 'devices' : 'link');
  const [selection, setSelection] = useState(() => selectShare(service, devices.filter(({ value }) => value === peerId), retry));
  const { candidates, recipients, changed, choose } = reviewShare(selection, service, devices);
  const [duration, setDuration] = useState<Duration>('day');
  const [lan, setLan] = useState(false);
  const [limit, setLimit] = useState<number | string>(1);
  const direct = useCommand(async () => {
    const result = await shareService(client, service, recipients);
    setSelection(selectShare(service, result.failed.map(({ recipient }) => recipient)));
    if (!result.failed.length) onClose();
    return result;
  });
  const create = useCommand((sameNetwork: boolean) =>
    createShareLink(client, service, { duration, lan: sameNetwork, max_devices: Number(limit) }));
  const sameNetwork = !lan && create.error instanceof ApiError && create.error.detail.code === 'INVITE_NOT_READY';
  const busy = direct.isPending || create.isPending;
  const starting = !node || ['starting', 'stopping'].includes(node.runtime);
  const canCreate = !starting && Number(limit) >= 1;
  const directMode = method === 'devices';
  return <FormModal title={t('sharing.title', { name: service.name })} opened onClose={onClose} submitting={busy}>
    <Stack gap="md" className={classes.form}>
      <ErrorNotice error={error} />
      {create.data ? <CreatedLink created={create.data} lan={create.variables} onClose={onClose} /> : <>
        {(directMode || !!candidates.length) && <SegmentedControl fullWidth value={method} onChange={setMethod} disabled={busy}
          aria-label={t('sharing.method')} data={[
            { value: 'link', label: t('sharing.link') }, { value: 'devices', label: t('sharing.devices') },
          ]} />}
        {directMode && <RecipientPicker devices={candidates.map(({ value, label }) => ({ value, label }))} disabled={busy}
          selected={recipients.map((item) => item.value)} onChange={(ids) => setSelection(choose(ids))} />}
        {(directMode || changed) && <ShareTarget service={service} changed={changed} />}
        {directMode ? <>
          {direct.data?.failed.map(({ recipient, error }) => <div key={recipient.value} role="alert">
            <Text size="sm" c="red">{t('form.failed', { device: recipient.label })}</Text>
            <Text size="sm" c="dimmed">{errorText(error)}</Text>
          </div>)}
          <ErrorNotice error={direct.error} />
          <Button loading={direct.isPending} disabled={!recipients.length || starting} onClick={() => direct.mutate(undefined)}>
            {node?.runtime !== 'running' ? t('service.startShare') : direct.data?.failed.length ? t('sharing.retry') : t('common.share')}
          </Button>
        </> : <>
          <DeviceLimit value={limit} onChange={setLimit} disabled={busy} />
          <Stack gap={8}>
            <Text size="sm" fw={500}>{t('sharing.duration')}</Text>
            <SegmentedControl<Duration> fullWidth aria-label={t('sharing.duration')} value={duration} onChange={setDuration}
              disabled={busy} data={durations.map((value) => ({ value, label: t(`sharing.${value}`) }))} />
          </Stack>
          <Switch label={t('sharing.lan')} checked={lan} disabled={busy} onChange={(event) => { setLan(event.currentTarget.checked); create.reset(); }} />
          <Text size="sm" c="dimmed">{t(duration === 'permanent' ? 'sharing.permanentHint' : 'sharing.temporaryHint')}</Text>
          {sameNetwork ? <Button variant="light" disabled={!canCreate} onClick={() => create.mutate(true)}>{t('sharing.useLan')}</Button>
            : <ErrorNotice error={create.error} />}
          <Button loading={create.isPending} disabled={!canCreate} onClick={() => create.mutate(lan)}>
            {node?.runtime === 'running' ? t('sharing.generate') : t('sharing.start')}
          </Button>
        </>}
      </>}
    </Stack>
  </FormModal>;
}
