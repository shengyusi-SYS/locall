import { useTranslation } from 'react-i18next';
import { useEffect, useState } from 'react';
import { Button, Group, Stack, Text, TextInput } from '@mantine/core';
import { useLocalizedForm } from '../useLocalizedForm';
import { useMutation, useQueryClient } from '@tanstack/react-query';
import { api, read } from '../api/client';
import type { Device, Entry, NodeView } from '../api/types';
import { deviceNameError } from '../deviceNames';
import { ErrorNotice, FormActions, FormModal } from './shared';

export function DeviceNameForm({ name, onClose, dialog = false }: { name: string; onClose?: () => void; dialog?: boolean }) {
  const { t } = useTranslation();
  const client = useQueryClient();
  const [saved, setSaved] = useState(false);
  const form = useLocalizedForm({ initialValues: { name }, validate: { name: (value) => deviceNameError(value) } });
  const isDirty = form.isDirty();
  useEffect(() => {
    if (isDirty) return;
    form.setValues({ name });
    form.resetDirty({ name });
  }, [name, isDirty]);
  const mutation = useMutation({
    mutationFn: (value: string) => read(api.PATCH('/api/v1/settings', { body: { node_name: value } })),
    async onSuccess(result) {
      await Promise.all([client.cancelQueries({ queryKey: ['settings'] }), client.cancelQueries({ queryKey: ['node'] })]);
      const updated = result.node_name;
      client.setQueryData(['settings'], result);
      client.setQueryData<NodeView>(['node'], (node) => node && ({ ...node, name: updated }));
      form.setValues({ name: updated });
      form.resetDirty({ name: updated });
      setSaved(true);
      onClose?.();
    },
    retry: false,
  });
  const unchanged = form.values.name.trim() === name;
  const content = <form onSubmit={form.onSubmit(({ name: value }) => { if (!mutation.isPending && !unchanged) mutation.mutate(value.trim()); })}>
    <Stack gap="sm">
      <Group className="inline-name-form" wrap="nowrap" align="flex-start"><TextInput className="row-content" aria-label={t('settings.name')} description={dialog ? t('device.visible') : undefined} disabled={mutation.isPending} {...form.getInputProps('name')} />
        {!dialog && <Button type="submit" loading={mutation.isPending} disabled={unchanged}>{saved && unchanged ? t('common.saved') : t('common.save')}</Button>}
      </Group>
      <ErrorNotice error={mutation.error} />
      {dialog && <FormActions loading={mutation.isPending} onCancel={onClose} disabled={unchanged} />}
    </Stack>
  </form>;
  return dialog && onClose ? <FormModal title={t('device.rename')} opened onClose={onClose} submitting={mutation.isPending}>{content}</FormModal> : content;
}

export function DeviceNameDialog({ name, onClose }: { name: string; onClose: () => void }) {
  return <DeviceNameForm name={name} onClose={onClose} dialog />;
}

export function DeviceAliasDialog({ device, onClose }: { device: Device; onClose: () => void }) {
  const { t } = useTranslation();
  const client = useQueryClient();
  const form = useLocalizedForm({ initialValues: { alias: device.alias ?? '' }, validate: { alias: (value) => deviceNameError(value, true) } });
  const mutation = useMutation({
    mutationFn: (alias: string) => read(api.PATCH('/api/v1/devices/{peer_id}', { params: { path: { peer_id: device.peer_id } }, body: { alias } })),
    async onSuccess(updated) {
      await Promise.all([client.cancelQueries({ queryKey: ['devices'] }), client.cancelQueries({ queryKey: ['entries'] })]);
      client.setQueryData<Device[]>(['devices'], (devices) => devices?.map((item) => item.peer_id === updated.peer_id ? updated : item));
      client.setQueryData<Entry[]>(['entries'], (entries) => entries?.map((entry) => entry.peer_id === updated.peer_id ? { ...entry, peer_name: updated.name } : entry));
      onClose();
    },
    retry: false,
  });
  const unchanged = form.values.alias.trim() === (device.alias ?? '');
  return <FormModal title={t('device.editAlias')} opened onClose={onClose} submitting={mutation.isPending}>
    <form onSubmit={form.onSubmit(({ alias }) => { if (!mutation.isPending && !unchanged) mutation.mutate(alias.trim()); })}><Stack>
      <Text size="sm" c="dimmed">{t('device.reported', { name: device.reported_name })}</Text>
      <TextInput label={t('device.alias')} placeholder={device.reported_name} description={t('device.aliasHint')} disabled={mutation.isPending} {...form.getInputProps('alias')} />
      <ErrorNotice error={mutation.error} />
      <FormActions loading={mutation.isPending} onCancel={onClose} disabled={unchanged} />
    </Stack></form>
  </FormModal>;
}
